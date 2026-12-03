# Native regex-replace extension

Load the `regex-replace-pi-tool` package as hidden `<native:regex-replace-pi-tool>` only when a user path selects it.

- Use the shared Rust replacement engine in-process. The native tool must work without `regex-replace-json` installed. Do not invoke a replacement helper or fall back to one.
- Register `regex_replace` with the supplied TypeScript tool's exact schema, descriptions, prompt guidance and required approval.
- Serialize operations. Plan first with the execution context cwd, one leading `@` removed from the glob, and limits defaulting to 100 files, 10 MiB input, and 10000 matches. Dry run returns the plan. Apply passes its hash and sorted unique absolute targets while holding the shared file mutation queues for all targets.
- Pass the plan and apply requests directly to the engine. Surface engine failures, including exact-count and stale-plan errors, to the caller. No temporary JSON request file is needed.
- Reject pre-cancelled execution before planning. Cancellation during planning must not start an apply. Once an apply starts it must finish with its file locks held, even if the caller stops waiting.
- Preserve the summary, joined diffs, 8 KiB / 1000-line model output limit and truncation notice. Retained JSON details have an 8 KiB limit. Render preview/apply calls, summaries, expanded colored diffs, partial progress and invalid-details errors as in the supplied source.
