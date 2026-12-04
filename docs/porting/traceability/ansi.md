# coding-agent ansi traceability

Pinned source: `packages/coding-agent/src/utils/ansi.ts` at `258073c32`.

Differential proof: request `26001` executes the pinned module and compares 237 generated compatibility inputs (fixed cases plus ESC/C1 combinations sampled every third character). Focused tests: `crates/pi-coding-agent/tests/ansi.rs`.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `ansi.ts:35-42` | Complete OSC sequences end at the first BEL, `ESC \\`, or C1 ST. CSI sequences accept ESC/C1 introducers, optional `;`/`:` parameters, and the frozen final-byte set. Private `<`, `=`, `>` prefixes are accepted only after ESC `[` or C1 CSI. | `utils::ansi::ansi_regex` uses matching branches and ASCII `[0-9]` classes. Focused private-parameter and bare-ESC keypad cases; differential request `26001`. |
| `ansi.ts:45-49` | Non-string input throws `TypeError`. | Approved typed-boundary exclusion: Rust accepts `&JsString` only. |
| `ansi.ts:51-53` | The fast path returns input unchanged when it has no ESC or C1 CSI introducer. | `for_each_ansi_free_span` skips regex search and visits the original nonempty units as one span; focused `preserves_text_without_escape_introducers`. |
| `ansi.ts:60-62` | `splitIncompleteAnsiSuffix` holds a trailing incomplete OSC or CSI so a later chunk can complete it. It searches only the last 256 UTF-16 units; longer sequences pass through. | `split_incomplete_ansi_suffix(&JsString) -> Result<(JsString, JsString), JsRegexError>` borrows the final 256 units, checks for introducers there, and translates `JsRegex::first_match_range`'s window-relative start into the original offset for the owned split. Focused tests cover private CSI, bare ESC, OSC, completed CSI, keypad text, and a 300-unit unterminated OSC. |
| `ansi.ts:80-81` | Global replacement strips every complete match. | `for_each_ansi_free_span(&JsString, impl FnMut(&[u16]))` visits nonempty original gaps between complete match ranges and the trailing span; `strip_ansi(&JsString) -> JsString` appends these units into one owned output. Focused fixed corpus plus the 237-input differential. |

## Discrepancies

- JavaScript `\d` is ASCII-only; Rust uses `[0-9]` to preserve that behavior.
- Non-string runtime inputs are excluded by the typed Rust API.

## Proof inventory

- Focused cases: 18 source-corpus inputs, single-byte ESC finals, private CSI prefixes, bare-ESC keypad text, bounded incomplete suffixes, and the no-introducer fast path.
- Differential request `26001`: 237 generated inputs. Request `26002` (`coding_agent_ansi_split_and_strip_match_raw_utf16`): 20 raw-unit cases compare complete, pending and stripped unit arrays with frozen TypeScript. Includes empty/plain raw text, lone surrogates and pairs, OSC 256/257-unit boundaries, windows beginning within payloads or bisecting pairs, trailing ESC and complete terminators, C1 CSI boundaries, and adjacent complete/incomplete sequences.
- Bash streaming differential fixtures cover CSI/OSC splits, incomplete UTF-8, empty output callbacks, long unterminated sequences, and rolling-tail retention; post-change verification is recorded in the Bash executor trace.
