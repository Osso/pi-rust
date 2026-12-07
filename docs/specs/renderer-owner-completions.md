# Renderer owner completions

Native scheduling boundary for frozen edit previews. [Edit proof map](../porting/traceability/edit.md).

## Contract
- [x] Completing preview IO must not mutate renderer state or invoke invalidate during the current synchronous render sequence.
- [x] Bind an optional completion executor to ToolRenderState. Interactive tool rows dispatch through the existing UiRequest owner channel; its drain polls completions on the UI owner loop.
- [x] Check the request key when the owner applies the completion, then update preview and invalidate in one task. Disposed UI owners use the existing no-op request boundary.
- [x] Tests that await previews bind a test owner and drain only on yield; the fixture asserts completion runs on its creator thread.
- [x] Public reusable HTML rendering accepts the same optional executor; callers observing after
  await bind one. Production one-shot export supplies None. A custom tool can reuse the edit
  renderer; if its preview rejects, the synchronous export must finish writing HTML before the
  fatal handler runs. Built-in `edit` is rendered by the HTML template, not this path
  (`tool_renderer::owner_bound_html_renderer_shows_the_edit_preview_after_the_owner_applies_it`,
  `export_html::ownerless_export_writes_html_before_a_rejected_edit_preview_is_fatal`).

## Frozen owner-less export
`export-html/index.ts:184-230` renders calls/results in a synchronous loop. `tool-renderer.ts:86` supplies a no-op invalidate, and113-115 convert component lines to a string immediately. Later preview resolution cannot change those snapshots. None therefore has no async rerender target; no thread-timing fallback is installed.

The reusable HTML API's observable-after-await case is distinct: its owner executor applies preview state before the next observation, preserving matching-error suppression. The two native tests above cover the owner and ownerless HTML boundaries.

## Proof
`edit-render-lifecycle-red.log` proves native early invalidation. `edit-render-owner-green-2.log`:12/0 across direct lifecycle, reusable/snapshot HTML, six frozen on-disk preview fixtures and existing component behavior tests. The test-only transport is not a production queue.

## Scope
Rejected compute promises are not successful no-target completions. Preserve their native rejection through the shared uncaught boundary with or without an owner; an owner queues that boundary on its loop. The default handler exits1 with the original Node error headline, not a fabricated stack. The ownerless HTML export test checks default subprocess exit/stderr and synchronous-turn ordering
for a URI host error. No native test checks the same rejection with an owner bound.

The synchronous session export marks a private boundary through the file write. Outside that boundary a bare synchronous Rust caller with neither an owner nor an event loop cannot signal the end of its turn. Its rejection remains fatal, but ordering against its next statement is unresolved; the original subprocess assertion was deleted with the oracle test.

No new production queue, dependency or JavaScript scheduler implementation. Existing background IO remains; only completion application crosses the owner boundary. Whole edit module closure remains separate.
