# tui.ts frozen traceability

Reference: immutable `4d836f6c5`, `packages/tui/src/tui.ts` (2374 lines).
Rust frozen-mapped implementation: `crates/pi-tui/src/tui.rs::TuiRenderer`, exported as concrete root `TUI`. Frozen has one TUI class, not the later TuiBase/TuiMainScreen hierarchy. Internal later renderers remain for Q2/Q13 consumers; they are not frozen root exports. [Q1 proof](../q1-tui-core-proof.md).

| Frozen exports/function group | Rust representation | Current proof |
|---|---|---|
| Component, Focusable, isFocusable, Container, CURSOR_MARKER | Rc/RefCell component handles, focus trait, container, same marker | rendering/focus/overlay and root constructor tests |
| FixedCell; create/place/clear/update/dispose; patch/apply/write | same handles/state; exact column/viewport/pending-render/overlay/width guards and reset bytes | fixed_cell + full-stream differential |
| RenderRegionRect/RenderRegion; create/map/unmap/place/clear/dispose/request/try/write/prepare | same handles, generation, descendant lookup and full-width/viewport safety | render_region + render_region_safety |
| FlowRenderRegionLayout/FlowRenderRegion; build/splice/shift/plan/apply/getWritable | same layout/state planning, fixed-cell/cursor placement shifts | render_region + empty-flow source differential |
| Overlay options/anchors/margins/percent sizing; resolve/composite functions | same data and segment compositing; frozen min-then-max bound clamp | overlay_options, CJK/style/short-content regressions, oversized-margin source differential |
| focus restoration/ancestor/mounted/retarget/topmost/visibility; overlay handle methods | explicit eligible/blocked/inactive state and focus-order stack | overlay_non_capturing + full-stream focus scenarios |
| start/stop, input listeners, debug handler, focus reports, release/repeat filter | shared core drives regular renderer; focus reports are consumed without toggling terminal reporting or gating renders | tui_focus, fixed_cell focus-report regression, render_region focus-report regression, cell-size input, repeat start/stop source scenarios |
| requestRender/schedule/renderPendingState | driver-owned scheduling; forced state reset deferred until execution, not request; theme refresh invalidates the tree before a frame, after input dispatch | full-stream `requestRender(true); stop()` RED/GREEN; [mounted settings theme regression](interactive-mode.md#pin-0da55c1d3-settings-theme-refresh) |
| OSC11/color-scheme queries/notifications, consume methods | pollable handles instead of promises; expired OSC11 queries retain reply order | color parser proof + late-reply full-stream differential |
| line resets, cursor extraction/positioning | same normalization/segment reset/visible viewport cursor search | tui_render, render_region and source byte streams |
| Kitty header/ids/reserved rows/delete/expanded diff range | same integer parsing and placement/deletion behavior | tui_render and kitty-header regression |
| doRender/commit frame; full/visible/differential render | frozen in-place visible repaint after upward shrink; full-render fallback remains for Kitty images taller than the screen; appended images scroll into view without a full render when they fit | full-stream shrink/resize/Termux/fixed-cell/overlay matrix + empty-flow RED/GREEN + appended-image regression |
| debug redraw/crash logs, PI_TUI_DEBUG dump | default HOME/.pi/agent; ISO headers; exact dump labels/JSON/output payload in /tmp/tui; append failures propagate | differential_tui_debug, differential_tui_debug_failures, tui_render logging cases |

## Removal of old-only renderer mode (2026-10-22)

Frozen `packages/tui/src` has no `TuiMode`, fullscreen renderer or alternate-screen 1049 sequence. Removed remaining native enum and renderer mode methods, plus stop options/preserve-screen/leading-space branches only used by that deleted renderer. Native extension UI backend no longer invents a mode property; all fixtures use the single renderer. Coding-agent assistant streaming always follows its frozen regular transcript-tail path.

The 258073c32 pin removes focus-report enable/disable writes and the focus-state render gate. Rust consumes `CSI I`/`CSI O` reports without forwarding them; normal renders, fixed-cell writes and render-region writes remain available after a focus report. PTY worker-crash tests do not branch on unsupported fullscreen settings or assert 1049 output; raw-mode restoration, cursor/paste/keyboard restoration, exit status and crash text assertions remain.

## Representation details

TuiBase/TuiExt/RendererApi composition is Rust scaffolding; it is not asserted to be a frozen exported class hierarchy. OverlayHandle::unfocus_to maps the target option. Numeric unsubscribe handles map to weak callback identities, retained for the TUI lifetime; removal upgrades the callback and compares Rc pointers against active listeners, not insertion generations. Thus any old or repeatedly invoked handle removes a re-registered identical callback without retaining inactive callback captures. Separate insertion IDs preserve live Set dispatch order. Components mutably borrowed during handle_input receive deferred focus updates before dispatch completes. Timers are driven through process_events/flush_pending; explicit setters support deterministic environment-dependent tests. For queued application callbacks, `process_events_with` and `process_events_with_async` share one dispatch path. They run the caller's callback after each terminal event and stop dispatch when it returns false. `flush_pending_renders` does not poll for input. See the [question center](questions-tui.md), [config selector](config-selector.md), and [interactive mode](interactive-mode.md#pin-0da55c1d3-batched-terminal-input) regressions.

Debug dump filenames contain current epoch milliseconds and a nondeterministic base-36 suffix; exact time/random bytes are not compared across processes. File directory, diagnostic fields, pretty/compact JSON payload and terminal bytes are compared. No live host HOME or terminal is used by proofs.

## Approved numeric-domain deviation (2026-10-21)

Frozen lines 1154-1170 parse positive CSI cell-size numbers without a u32 bound. `ESC[6;4294967296;20t` is consumed in frozen (`inputs: []`); Rust currently forwards it because Q2's CellDimensions is u32. User approved retaining this numeric-domain gap on 2026-10-21; no public image API widening. Exact frozen/Rust observations: `/tmp/pi-rust-repin-tui-core/wide-cell-{frozen,rust}.log`. Coverage is done within this approved restriction and the F1–F5 closures below.

## Verifier closures (2026-10-21)

F1: frame commit owns its RefCell guard and drops it before stop; `verifier_regressions::overwidth_stops_terminal_before_descriptive_panic` asserts descriptive width panic, end-of-content move, cursor-show, terminal-stop bytes, and stopped rendering. Shared main-screen/flow callers no longer retain an outer frame borrow.

F2: `RenderRegion::try_render` attempts the region write without scheduling; `render_region::try_render_*` proves success, disposed/cleared failure and no root-render side effect versus request_render. Deferred legacy handles return false without scheduling.

F3: Container/TuiBase remove only the first Rc-identical child. F4: listener registration deduplicates Rc pointer identity, duplicate subscriptions share an unsubscribe ID, old/repeated unsubscribe handles remove the Rc-identical callback after re-registration, and dispatch follows the live insertion-ordered registry including additions/removals. F5: absent an explicit test override, TERMUX_VERSION is checked dynamically and empty means false. Behavioral proof: `verifier_regressions` duplicate-child, callback-identity/live-dispatch and Termux fixtures derived from verifier probes. F4b: `stale_input_unsubscribe_removes_reregistered_callback` and `stale_color_unsubscribe_removes_reregistered_callback` execute duplicate registration → second unsubscribe → re-register L → first unsubscribe → dispatch, comparing count 0 against immutable tui.ts via `stale-input`/`stale-color` oracle scenarios. Each also reuses the already-invoked first handle after another re-registration. The earlier duplicate tests did not cover this lifetime ordering.

## Width-error cleanup precedence

[Contract](../../specs/tui-width-errors.md). Frozen :2193–2220 crash-log→stop→exact width Error now returns original `CallbackError` through renderer/commit/render queue/partial-region APIs. The application outer render loop invokes shared uncaught authority. Width panic removed. `raw_frame::width_error_preserves_cleanup_throw_precedence_and_crash_log` actual frozen/native source proof asserts both stop-success exact Error and stop-failure raw-surrogate precedence, file bytes (timestamp excluded), and log-before-stop event. Both genuine native REDs: `renderer-width-both-native-red.log`; targeted GREEN `renderer-width-green-2.log`. Final integration evidence: `editor-result-tui-regression.log` 87/87 (raw frame/terminal/render/differential/region/fixed-cell subsets); lifecycle1/1 and31 distinct coding-agent consumer tests GREEN. Workspace/all-targets0 errors/0 warnings; scoped package all-target clippy0 owned/1697 other warnings; pinned TS/Biome/fmt/inventoryPASS. Parent3175f4f8 merged before final gates, native revisionec373860. [Exact commands/proof boundaries](interactive-external-editor.md#result-api-checkpoint).

## Width-error regression harness (2026-10-25)

`verifier_regressions` still expected a Rust panic after render_now became
fallible. It now reads the returned error and compares the same first line
and terminal-stop bytes against the frozen throw/catch oracle. No panic
catching, relaxed comparison or runtime change is introduced.

## Re-pin 258073c32 delta (closed)

The new `scrollback.ts` helper and its `tui.ts` call site are ported. When a changed row is above the viewport, Rust compares the previous viewport rows with the corresponding suffix in the next render. It repaints from the shifted top only when that suffix is unchanged; otherwise it keeps the previous top. Kitty-image rows force a full-render fallback only when the image is taller than the screen. See [scrollback traceability](scrollback.md).

Other observable deltas are covered: same-size resize events repaint only the live viewport, including reserved Kitty-image rows; stale cursor markers are all removed after the first marker selects the hardware-cursor position; overlays default their maximum height to available space and hide the highest-focus-order overlay; and cursor hiding is skipped after stop. Focus reports do not enable terminal reporting, defer normal renders, or block fixed-cell/render-region updates. Region-line assignment and Rust's splice are equivalent for valid regions because rendering must return exactly `rect.height` rows and placement is bounded by the existing frame.

## Re-pin 4d836f6c5: appended Kitty images

Appending a Kitty image that extends below the viewport now scrolls reserved rows into view and stays on the differential-render path when its height fits the terminal. A full-render fallback remains when the image is taller than the screen. `tui_render::appended_kitty_image_scrolls_without_a_full_redraw` checks scroll bytes, viewport content, no full clear, and later differential output; `falls_back_to_full_redraw_when_kitty_image_is_taller_than_the_screen` checks the height limit; the full-redraw reservation test checks explicit forced rendering.

## Empty prior frame on Termux resize

The Rust deletion scan treated row 0 as present in an empty frame. Like the pinned TypeScript loop, it now skips the scan when the changed range has no old rows.

Native RED/GREEN: `tui_render::draws_kitty_image_when_empty_termux_frame_grows` reproduced the slice panic at 40×10 → 40×12. It now checks both reserved row clears and the Kitty placement bytes, with no image deletion or screen clear. `tui_render::deletes_changed_image_ids_before_drawing_moved_placements` still proves that the old placement is deleted before the replacement is drawn.

## Re-pin e731bb033 (2026-11-26)

`RootCompositor.children` exposes flow entries followed by bottom entries. `isComponentMounted` traverses both `Container` and `RootCompositor` descendants, so focus movement between mounted compositor children does not restore focus to an overlay. Rust uses the existing component downcast hook and returns the compositor's entry handles. `tui_focus::root_compositor_children_remain_mounted_during_focus_changes` mirrors the pinned root-compositor focus regression. Proof: the filtered `suite_interactive` test passes; `pi-tui` check and Clippy (`--all-targets -- -D warnings`), fmt check, `git diff --check`, and source inventory pass.

The pin adds an `exit` listener that calls `restoreOnExit`. Rust covers Pi-controlled stop and restore paths, but direct native `std::process::exit` bypasses Rust destructors and has no equivalent hook. This is the approved runtime gap; no unsafe hook or new dependency is added. Added TypeScript missing-index errors cover sparse or malformed array shapes that Rust's typed TUI API does not represent, within the approved typed-input gap.

Behavioral proof: `differential_tui` 7/7; `tui_focus` 6/6; `overlay_options` 26/26; focus-order hide regression 1/1; fixed-cell and render-region focus-report regressions 1/1 each; and `tui_render` includes same-size viewport and multi-row Kitty-image repaint cases.
- Bug-hunt fix (w37): mounted-focus traversal walks `render_region_children`, so children of shared-handle container adapters count as mounted. Test `children_of_shared_container_adapters_count_as_mounted`. Gap: render requests are driver-flushed (agent events, 50 ms idle poll); the frozen 16 ms elapsed-time throttle is not reproduced.

- Editor word wrap: the CJK wrap opportunity tests every scalar in a grapheme, as the unanchored `cjkBreakRegex.test` does (editor.ts:202-203); `suite_interactive editor_word_wrap::cjk_wrap_opportunity_matches_any_scalar_in_the_grapheme`.
