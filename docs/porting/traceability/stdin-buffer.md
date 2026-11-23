# stdin-buffer.ts frozen traceability

Reference: immutable `4f9e6f8a4`, `packages/tui/src/stdin-buffer.ts` (434 lines).
Rust: `crates/pi-tui/src/stdin_buffer.rs`. [Q1 proof](../q1-tui-core-proof.md).

| Export/function/branch | Rust mapping | Current proof |
|---|---|---|
| `StdinBufferOptions`, constructor | one `timeout: Duration`, default 10ms | default partial-CSI and custom-100ms lone-ESC differential RED/GREEN |
| `StdinBufferEventMap`, `on(data/paste)` | returned `Vec<StdinBufferEvent>` | chunk/paste and terminal-reply tests + source differential |
| `process(string/Buffer)` | `process`, `process_bytes` | string/BMP chunks; high-byte Buffer conversion unit cases |
| `isCompleteSequence` | `is_complete_sequence` | CSI, old mouse, OSC, DCS, APC, SS3, meta, incomplete branches |
| `isCompleteCsiSequence` | same-name Rust helper | final-byte range, Linux double-bracket prefix, rxvt `$`/`^`, and SGR mouse validation |
| OSC/DCS/APC termination | `is_complete_terminated_sequence` | BEL only for OSC; ST for all three |
| `parseUnmodifiedKittyPrintableCodepoint` | same-name Rust helper | alternate-codepoint grammar and duplicate raw printable suppression |
| `extractCompleteSequences` | same-name Rust helper | batched text, Linux/rxvt keys, terminal-reply cancel/restart, WezTerm ESC ESC, and codepoint grouping |
| paste begin/accumulate/end, content before/after | `begin_paste`, `process_paste_chunk` | unit + differential event ordering |
| `emitDataSequence` | same-name Rust helper | single-codepoint Kitty duplicate suppression, including astral codepoints |
| `flush`, `clear`, `getBuffer`, `destroy` | same methods (`buffer` getter) | explicit flush, no-emission clear, pending-timeout destruction |
| timeout emission | `next_deadline` + `poll` | real frozen timer differential; reply-header suppression and control-string recovery tests |

Removed later `escapeTimeout`/`escape_timeout` option and 50ms sequence default. Frozen applies the same timeout to lone ESC and all other incomplete sequences.

Representation boundary: Rust owns timer driving and returns events instead of using EventEmitter. Process buffers and events use `JsString`; plain text groups a valid surrogate pair into one codepoint event, while a lone surrogate remains one UTF-16 unit. Whole paste payloads preserve the source units. `process_bytes` remains the UTF-8 boundary. Invalid JS runtime input types are outside the typed Rust API.

## Native UTF-16 buffer

Process/paste/flush events and persistent buffers use `JsString`. Plain-text extraction advances by one JavaScript codepoint (one UTF-16 unit for BMP/lone-surrogate values, two for a valid pair). `raw_stdin` compares raw unit/chunk boundaries, OSC/DCS/APC/mouse, astral event grouping, paste and Kitty duplicate events/state against frozen source. ProcessTerminal forwarding is covered through its actual buffer and public feed/poll path.

## Re-pin 258073c32 delta (done)

The pin adds recognized OSC 10/11, OSC 4 palette, OSC 7501, XTVersion DCS, and Kitty graphics APC reply headers. Those buffers do not get a timeout; CAN/SUB cancels a recognized reply and a new ESC restarts parsing, while a trailing ESC remains buffered for ST detection. On timeout, other control strings emit their initial ESC+character as an Alt sequence and reprocess the tail.

The pin also treats `ESC[[` as an incomplete Linux-console CSI prefix, completes rxvt `ESC[digits$`/`^` keys, emits plain astral text as one codepoint event, and suppresses matching raw duplicates after Kitty CSI-u. Native tests cover these cases. The value-existence and optional-buffer-byte source edits are type narrowing and add no runtime change.

Proof: `cargo test -p pi-tui --test suite_core stdin_buffer::` passes 36/36, including the frozen differential; `raw_stdin::` passes 3/3. Status: done.
