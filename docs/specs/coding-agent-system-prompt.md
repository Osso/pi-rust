# Coding-agent system prompt

Baseline: frozen `4f9e6f8a4`, core/system-prompt.ts.

Custom/default prompts preserve native UTF-16 and append, in order: nonempty appended prompt, project context, nonempty user rules, read-enabled skills, local Current date and slash-normalized cwd. Neither branch adds a final newline. Date uses unpadded year and two-digit month/day.

Default prompts show only selected tools with truthy snippets; deduplicated guidelines retain source insertion order, including the spawn_agent+pyrun_eval bridge guidance. With `spawn_agent` selected, the main-session prompt recommends a [foreman](foreman.md) for larger assignments and tells the parent to specify the goal, scope, completion criteria and verification, review the report, and call `close_agent`. A child runtime keeps the explore guidance, but not the main-session delegation guidance for foremen, implementers, verifiers, documentation updates or reviewers. The spawn-tool guidance exempts foremen from the consultation limit. Empty append/snippet strings are false, not whitespace-trimmed. Documentation text/paths match the common pin; post-pin environment-variable guidance is absent.

A Rust-only injected clock controls tests without changing production wall-clock behavior. Both runtimes receive identical fixed milliseconds/time zones; prompt output is never date-normalized.
