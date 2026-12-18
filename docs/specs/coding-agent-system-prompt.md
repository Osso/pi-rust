# Coding-agent system prompt

Baseline: frozen `4f9e6f8a4`, core/system-prompt.ts.

Custom/default prompts preserve native UTF-16 and append, in order: nonempty appended prompt, project context, nonempty user rules, read-enabled skills, local Current date and slash-normalized cwd. Neither branch adds a final newline. Date uses unpadded year and two-digit month/day. The `<repo_docs_files>` section (every file under the prompt cwd's `docs/`, except the `claw-specs`, `openclaw` and `wiki` directories, sorted) follows the user rules, or ends the prompt without them.

A session's prompt inputs other than tools (cwd, context files, rules, skills, custom and appended prompt, date, docs tree) are fixed until compaction, `/reload` or relocation, so the provider prompt cache survives restarts (user decision 2026-12-18). Before its first request with new inputs, the session appends them as a `system_prompt_basis` custom entry; on start it rebuilds the prompt from the latest one on its branch. Compaction and `/reload` take up the current inputs. Tests: `agent_session_runtime::part_2::restart_rebuilds_the_recorded_system_prompt` and `compaction_refreshes_the_recorded_system_prompt`.

Default prompts show only selected tools with truthy snippets; deduplicated guidelines retain source insertion order, including the spawn_agent+pyrun_eval bridge guidance. With `spawn_agent` selected, the main-session prompt recommends a [foreman](foreman.md) for larger assignments and tells the parent to specify the goal, scope, completion criteria and verification, review the report, and call `close_agent`. A child runtime keeps the explore guidance, but not the main-session delegation guidance for foremen, implementers, verifiers, documentation updates or reviewers. The spawn-tool guidance exempts foremen from the consultation limit. Empty append/snippet strings are false, not whitespace-trimmed. Documentation text/paths match the common pin; post-pin environment-variable guidance is absent.

A Rust-only injected clock controls tests without changing production wall-clock behavior. Both runtimes receive identical fixed milliseconds/time zones; prompt output is never date-normalized.
