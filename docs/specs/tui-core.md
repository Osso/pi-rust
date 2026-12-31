# TUI core frozen compatibility

Reference: [source lock](../porting/source-lock.json), `4f9e6f8a4`.

- Built-in keybinding defaults match the 32-action frozen registry; later alternate-screen/history actions and modified viewport aliases are not defaults.
- StdinBuffer uses one timeout, default 10ms, for every incomplete sequence; paste accumulation, duplicate printable suppression and explicit flush preserve frozen event order.
- Terminal Shift+Enter normalization applies only to Apple Terminal. Protocol negotiation preserves complete input ordering. Progress clear writes OSC `9;4;0;` terminated by BEL.
- Color scheme reports accept one or more adjacent strictly framed reports; the last one decides the scheme (`258073c32` re-pin). StdinBuffer keeps adjacent reports from one input chunk together as one input event, so a startup query and live sync both see the last report (`crates/pi-tui/tests/terminal.rs::adjacent_color_scheme_reports_in_one_chunk_arrive_as_one_input_where_the_last_wins`).
- Width uses frozen base-grapheme semantics, not later terminal-spacing-mark/conjunct corrections. Normalization decomposes Thai/Lao AM only, preserves tabs. Wrapping preserves explicit blank rows across LF, CRLF, and CR. Truncation does not add an OSC8 close absent from frozen.

Internal later-only component/interactive helpers remain pending Q2/Q13; they are not frozen package-root exports.

## Approved boundaries

User-approved numeric-domain deviations (2026-10-21): byte RGB rejects non-finite channels; flags reject non-finite values; usize dimensions exclude negative/fractional/non-finite environment values; u32 cell sizes reject >u32 reports and forward them as input. Retain these behaviors without API widening. Native Darwin modifiers and Windows VT-console helper remain approved platform gaps. Existing Rust driver-owned scheduling/event queues, byte-offset text APIs and valid-Unicode Strings remain representation adaptations; unrestricted JS number/surrogate behavior is not claimed.

## Stateful and process boundaries

The global keybinding manager preserves shared mutation identity across returned handles; registry replacement does not mutate old holders. Debug/crash default paths resolve HOME/.pi/agent regardless of PI_CODING_AGENT_DIR. PI_TUI_DEBUG emits complete diagnostic payloads under /tmp/tui; redraw-log append errors propagate like frozen. Write-log directory filenames use local YYYY-MM-DD_HH-MM-SS and pid; ignored logging failures create no missing parent.

Real terminal lifetimes preserve partial UTF8 across OS reads, reclaim the old stdin worker before restart, skip unavailable raw-mode operations for redirected stdin and extend drain idle time on raw data even if consumed as a protocol response. These contracts are proved against frozen using private sandbox PTYs/pipes, not a live terminal.

[Current proof and approved numeric domains](../porting/q1-tui-core-proof.md).

## e731bb033 re-pin requirements

- [x] Strip complete ECMA-48 CSI controls from text and HTML while preserving SGR styling and ordinary text.
- [x] Include an APC cursor marker at the first column of an extracted after-segment, even before visible after-text starts.
- [x] Treat flow and bottom `RootCompositor` entries as mounted children during focus restoration.
- [x] Align the old viewport with the next render by matching visible text rows; ignore blank rows, prefer the length shift on ties, and keep the old top when most visible rows changed.

Tests: Markdown 93 native + 2 differential; utility 5 filtered `suite_core` tests; root-compositor mounted-focus 1 test; scrollback 4 unit + 1 TUI render integration test. Crate check/Clippy, format, and inventory proof is recorded in the linked [TUI traceability](../porting/traceability/tui.md), [scrollback traceability](../porting/traceability/scrollback.md), and leaf traces.

## 4d836f6c5 re-pin requirements

- [x] An appended Kitty image that fits the terminal scrolls into view without a full redraw; a Kitty image taller than the screen uses the full-redraw fallback. See the [TUI traceability](../porting/traceability/tui.md).

## Kitty images on differential redraws

- [x] In Termux, draw a two-row Kitty image that appears after an empty frame on a height-only resize. Do not clear the screen or send a Kitty delete command.
- [x] On a differential redraw, delete an old Kitty placement in the changed rows before drawing its replacement.
- [x] A frame that changes no line, cursor position, cursor visibility or height writes nothing to the terminal. An idle Pi wrote the cursor about 19 times each second (`render_region::an_unchanged_frame_writes_nothing_until_the_cursor_changes`).
- [x] Terminal input and resizes wake the interactive loop at once. Without them, session events or a requested render for 2 s, the loop runs 4 times each second instead of 20, and the input thread sleeps until input arrives. Changes from other sources (extension requests, child transcripts) can then show up to 250 ms late (`main_interactive::part_2::an_idle_prompt_seldom_wakes_and_still_shows_a_key`).

[Capture-terminal proof](../porting/traceability/tui.md#empty-prior-frame-on-termux-resize).

## Long words after zero-width prefixes (`1de45929a`)

A pending zero-width prefix must appear on the first fragment of a long word, not on a separate row. Preserve semantic markers and raw UTF-16 units. Reopen active styles and OSC 8 links across fragments, retaining the original link terminator. Do not remove an explicit blank row even if it contains only style codes. See the [exact-output tests](../porting/traceability/wrap-ansi.md).

## Core identity and failure contracts

Overwidth changed-line errors restore end-of-content position, show the cursor and stop the terminal before propagating the descriptive error. RenderRegion.try_render never schedules a root render when it fails. Removing a child removes only its first identical reference. Input/color callbacks use Rc-pointer identity (JS function identity), deduplicate registration, and follow live Set iteration order. Every returned unsubscribe handle removes that callback's current registration whenever invoked, including after removal/re-registration or a previous invocation of the same handle. TERMUX_VERSION is dynamically read and only nonempty values enable its height-resize policy. Nested/restarted CSI extraction retains the frozen unanchored SGR match and carries its style across wraps.
