# Coding-agent resource loader

The resource loader discovers extensions, skills, prompts, themes, context files, rules, and system prompts for a coding-agent runtime. Frozen sources: `packages/coding-agent/src/core/resource-loader.ts`, `packages/coding-agent/src/core/skills.ts`, and `packages/coding-agent/src/core/package-manager.ts`. See the [resource-loader traceability](../porting/traceability/resource-loader.md), [skills traceability](../porting/traceability/skills.md), and [package-manager traceability](../porting/traceability/package-manager.md).

## What it must do

### Extension listeners

- [x] Replacing an extension set removes its listeners after the new set loads, while direct shared-bus listeners survive repeated reloads.

### Context files

- [x] Load context candidates only when they resolve to regular files; skip directories, missing paths, and non-directory parents without warnings.
- [x] Warn for other context-candidate stat, read, and realpath errors.
- [x] Exclude the global project-memory file before reading it through a project `docs/local/memory.md` path, including a symlink, while still loading instruction files from that ancestor.

### Rule files

- [x] Load only regular `.md` files, follow symlinks to regular files, skip directories, dangling symlinks, and self-referential symlinks, sort names by UTF-16 code units, trim contents, and omit empty files.
- [x] A rule-only refresh replaces both the loaded file list and the combined rule text. It drops deleted rules without reloading other resources. Report a denied directory scan or file metadata lookup with the affected path. Keep the previous rules and do not commit a compaction with an incomplete rule list. See [when compaction refreshes rules](coding-agent-system-prompt.md).

### Skills

- [x] Keeping discovery results alive across repeated loads preserves the skill name, description, and paths without keeping the `SKILL.md` bodies in memory.

- [x] Treat non-string YAML `name` and `description` values as missing. Use the skill directory name when `name` is missing; emit the required-description warning and skip the skill when `description` is missing or non-string.
- [x] Apply nested `.gitignore` rules within the subtree that contains the file. Preserve basename matching (`drafts/` matches at any depth), leading-slash anchoring (`/drafts/` matches only direct children), path-qualified rules, negation, and escaped literal `!`/`#` names.
- [x] Treat `SKILL.md` as a declared skill. Load other Markdown files only when frontmatter has a non-empty string description; ignore their parse and missing-description diagnostics, but still report read errors.
- [x] For auto-discovered `.agents/skills` roots, ignore direct Markdown files but include Markdown skills under nested grouping directories; retain `SKILL.md` discovery at root and nested directories.

### Package resource filters

- [x] Normalize paths before exact and glob package-filter matching. Force-exclude rules take precedence over force-include rules, which take precedence over ordinary excludes.
- [x] Apply package filters after manifest rules. A package filter cannot restore a manifest-excluded path or a resource type omitted by the manifest. An empty extension filter disables a single-file local extension.

### Startup diagnostics

- [x] In print, JSON and RPC modes, report each loaded skill and prompt-template diagnostic once as `Warning: <message>` on stderr, appending `: <path>` when present. Preserve the loader's message wording and leave the interactive resource display unchanged. Tests: `print_mode_wire::print_text_warns_once_for_missing_skill_without_changing_stdout`, `print_mode_wire::print_json_warns_once_for_invalid_prompt_template_without_changing_stdout`, `print_mode_wire::rpc_warns_once_for_missing_prompt_template_without_changing_protocol` (user-approved 2026-12-09, QA r88).
- [x] (user decision 2026-12-11, QA r142 F4) Skip a prompt-template or skill directory entry whose name is not valid UTF-8 with the warning `name is not valid UTF-8; skipped` and its path (invalid bytes shown as U+FFFD). This covers global, project, settings, package and CLI directories. Tests: `print_mode_wire::resource_paths::print_warns_for_non_utf8_names_in_global_prompt_and_skill_dirs`, `print_mode_wire::resource_paths::print_warns_for_non_utf8_names_in_cli_prompt_and_skill_dirs`.
- [x] (user decision 2026-12-11, QA r142 F5) A settings `skills` or `prompts` entry (not a pattern) that does not exist gets the same warning as the same `--skill` or `--prompt-template` path: `skill path does not exist` or `Prompt template path does not exist`, with the resolved path. One missing-path check covers CLI and settings paths; it is skipped for settings entries when `--no-skills` or `--no-prompt-templates` disables that resource type. Test: `print_mode_wire::resource_paths::print_warns_for_missing_settings_skill_and_prompt_paths_like_cli_paths`.

### Resource metadata

- [x] Preserve resolved package metadata when extension-discovered resources are added after reload, so skills, prompts, and themes retain their package or extension source information.

## How it works

- [Resource-loader branch map and proof](../porting/traceability/resource-loader.md)
- [Skill loading and validation proof](../porting/traceability/skills.md)
- [Package-manager discovery proof](../porting/traceability/package-manager.md)
- [Prompt-template parsing and diagnostics](coding-agent-prompt-templates.md)
- [Native user-extension identity and bridge coexistence](native-user-extensions.md)
- [Runtime rule scopes](rules-scope.md)

## Implementation inventory

- `crates/pi-coding-agent-tools/src/core/resource_loader.rs`, `resource_loader/context_files.rs` and `resource_loader/{reload,collisions}.rs` — context, rule, resource, prompt discovery, and reload-scoped extension event listeners.
- `crates/pi-coding-agent-tools/src/core/skills.rs` — skill frontmatter validation, directory loading, and ignore-rule rebasing.
- `crates/pi-coding-agent-packages/src/core/package_manager.rs` — auto-skill discovery and ignore-rule rebasing.
- `crates/pi-coding-agent-tools/src/core/rules_scope.rs` — shared and scoped rule-directory mapping.
- `crates/pi-coding-agent-tools/src/core/extensions/loader.rs` — extension path resolution and native factory lookup.
- `crates/pi-coding-agent/tests/resource_loader.rs` — focused context, rules, metadata, extension, and prompt-order behavior.
- `crates/pi-coding-agent-tools/src/core/extensions/native_identity_tests.rs` — native package identity behavior.
- `crates/pi-coding-agent/tests/native_user_extensions_process.rs` — real startup through configured native package paths.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/resource_loader.rs`, including `reload_replaces_extension_event_listeners_and_preserves_host_listeners` and `rules_refresh_from_disk_without_reloading_other_resources`.
- [`live_compaction_rejects_rule_stat_failure_and_can_retry`](../../crates/pi-coding-agent/tests/agent_session/prompt_rules_compaction.rs) — a denied rule metadata lookup reports `EACCES` and names the affected rule. It leaves the saved prompt basis unchanged and writes no compaction entry. After permissions are restored, a retry succeeds and saves both the edited rule and the linked rule.
- `crates/pi-coding-agent/tests/skills.rs`
- `crates/pi-coding-agent/tests/skill_metadata_memory.rs` — retained metadata and memory across repeated loads.
- `crates/pi-coding-agent/tests/package_manager.rs`
- `crates/pi-coding-agent-tools/src/core/extensions/native_identity_tests.rs`
- `crates/pi-coding-agent/tests/native_user_extensions_process.rs`

## Known gaps (current cycle)

- [x] Integration gates: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `scripts/source-inventory.py` pass (2026-12-04; 906 rows, 859 done, 47 gap); the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.

## Out of scope

- Executing arbitrary TypeScript extension modules; Rust resolves registered native ports through the [native user-extension contract](native-user-extensions.md).
- Exceptional filesystem races after a successful metadata check.
