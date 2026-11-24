# Traceability: `packages/coding-agent/src/core/export-html/ansi-to-html.ts`

Rust: `crates/pi-coding-agent-tools/src/core/export_html/ansi_to_html.rs`.
Tests: `crates/pi-coding-agent/tests/ansi_to_html.rs` and
`crates/pi-coding-agent/tests/differential_ansi_to_html.rs`, compiled under
`cargo test -p pi-coding-agent --test suite_interactive ansi_to_html::`.

## Exported behavior

| TypeScript | Rust | Proof |
|---|---|---|
| `ansiToHtml` | `ansi_to_html` | Native SGR palette/style cases and current-pin differential, including OSC 8 links. |
| `ansiLinesToHtml` | `ansi_lines_to_html` | Empty-line and adjacent-line output tests; differential corpus. |
| `stripAnsiEscapes` | `strip_ansi_escapes` | Removes recognized CSI, OSC, APC, and stray ESC units; custom-renderer whitespace test. |
| SGR parser and palette conversion | `parse_params`, `apply_sgr`, `color256_to_hex` | Current-pin differential includes standard, bright, 256-color, RGB, malformed parameter and large-number cases. |

## 258073c32 re-pin

The converter now recognizes SGR, other CSI, OSC and APC escape sequences. It
converts OSC 8 payloads to links only for `http:`, `https:` and `mailto:` URLs,
after JavaScript-compatible trimming and C0/DEL removal. It escapes the URL as
HTML and keeps style spans inside anchors. Other recognized controls are
removed, as are stray ESC units in visible text.

The current-pin differential passes, including styled links, unsafe schemes,
non-SGR sequences and Unicode. `tool-renderer.ts` uses the same stripping
function before it checks whether a rendered line is blank. Its custom-result
spacing case also passes.

No dependency was added. UTF-16 text stays in `JsString`; HTML escaping keeps
lone code units unchanged.
