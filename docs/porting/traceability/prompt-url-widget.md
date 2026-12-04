# Local `prompt-url-widget.ts`

Source: `/syncthing/Sync/Projects/archive/pi/.pi/extensions/prompt-url-widget.ts`, SHA-256 `788941bfbd6e0d319c70a79e9beed1ca39521656ac43e2cf6efa31c5f23e02f1`. This local extension is not part of the pinned `packages/` inventory. Native factory: `native_user_extensions::prompt_url_widget::extension(&ExtensionApi)`. The shared registry owns path selection.

| Source behavior | Native proof (`oracle/prompt-url-widget/cases.json`) |
|---|---|
| Match only the three line-anchored prompt headers, in PR → issue → advisory order. Preserve the first non-whitespace token, not every link. | `pr-priority`, `pr-failure`, `plain-url`, `unmatched-start` |
| Before agent start, retain an existing widget on a nonmatch. At session start, scan entries newest first, skipping non-user messages and non-text blocks. Clear only on a UI session start with no match. | `pr-priority`, `restore-blocks`, `unmatched-start`, `headless-prompt`, `headless-start` |
| Display immediately; run `gh pr/issue view` without blocking the hook, then replace the widget even if lookup failed. Rename only blank names, the raw target or either generated fallback name. Read the name again after lookup. | `pr-priority`, `pr-failure`, `restore-blocks`, `manual-rename`, `preserve-current`, `home-draft` |
| Resolve a direct advisory URL or read `advisory_url` from a draft relative to cwd or home. Prefer frontmatter when present. Query `gh api`; use its title, detail and URL on success, the canonical URL on query failure, or the original target when no reference resolves. | `advisory-draft`, `advisory-malformed-json`, `home-draft`, `draft-frontmatter-only`, `missing-draft` |
| Render a muted dynamic border and padded, wrapping text: accent title or target, optional muted author/detail, dim target. No key handler. | All widget traces compare rendered ANSI rows at 24 columns. Rust also invalidates, sends `q`, and checks that the rows do not change. |

The fixture runs the actual source with its TUI package, a recording UI, a private draft directory, in-memory names and a gated `pi.exec`. The Rust test runs the registered native hooks with an in-memory session manager, a recording UI and only a fixture `gh` on the child process's `PATH`. It compares argv, both widget frames, every name write and the final name. It does not contact GitHub or launch a live session. Concurrent completions are not ordered or cancelled by the extension; runtime scheduling is not a timing guarantee.

From the worktree root, reproduce the source trace and compare it with the committed fixture:

```sh
TSX_DISABLE_CACHE=1 /syncthing/Sync/Projects/archive/pi/node_modules/.bin/tsx oracle/prompt-url-widget/capture.mjs /syncthing/Sync/Projects/archive/pi/.pi/extensions/prompt-url-widget.ts | diff -u oracle/prompt-url-widget/expected.json -
cargo test --locked --offline -p pi-coding-agent-extensions --lib prompt_url_widget
```
