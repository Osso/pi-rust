# Lossless syntax highlighting

Frozen `packages/coding-agent/src/utils/syntax-highlight.ts` and `html.ts` at `4f9e6f8a4` define text behavior. [Implementation and proof mapping](../porting/traceability/syntax-highlight.md).

## What it must do

- [x] Preserve JS UTF-16 code units through code, language names, regex captures, HTML, formatter callbacks and return values.
- [x] Highlight registered named languages.
- [x] Select auto-detection for absent or empty language; retain raw subset strings without scalar conversion.
- [x] Return exact unknown-language Error messages, including raw names, through `HighlightError.message` rather than panic or fallback output.
- [x] Decode named/numeric HTML entities, including surrogate code points, and consume UTF-16 unit offsets.
- [x] Accept all 189 serialized grammar names and preserve source text through highlighting.
- [x] Produce exact themed output on representative samples for TypeScript (including JSX), Go, C, C++, Java, JSON, YAML, INI/TOML, Bash, SQL, XML/HTML, CSS, Markdown, diff, Ruby, PHP, Rust, Python, and JavaScript. Every registered alias of these 19 grammars must produce identical output to its canonical name on the same samples.

## Grammar generator contract (2026-12-11)

`node scripts/hljs-grammar-gen.mjs <highlight.js package dir> <output.json>`

The highlight.js 10.7.3 package directory can be absolute or relative to the working directory. Before writing, the generator must produce each of the [189 expected grammar keys](../../scripts/hljs-language-keys.txt) exactly once. Only the unsupported Mathematica and R callbacks may be omitted. An empty or incomplete index, duplicate keys, or any other load or serialization failure must produce a nonzero exit and leave existing output unchanged.

Test path: `scripts/test_hljs_grammar_gen.py`.

## How it works

- [Highlighting traceability](../porting/traceability/syntax-highlight.md).
- [HTML traceability](../porting/traceability/html.md).

## Implementation inventory

- `crates/pi-coding-agent-base/src/utils/syntax_highlight/mod.rs` — native public API and HTML renderer.
- `crates/pi-coding-agent-base/src/utils/syntax_highlight/hljs.rs` and `hljs/` (`compile.rs`, `highlighter.rs`, `emitter.rs`) — native grammar interpreter using the shared JS regex authority.
- `crates/pi-coding-agent-base/src/utils/syntax_highlight/grammars.json` — unchanged frozen grammar IR.
- `crates/pi-coding-agent-base/src/utils/html.rs` — shared UTF-16 entity decoder.

## Tests asserting this spec

- `crates/pi-coding-agent/tests/syntax_highlight.rs`.
- `crates/pi-coding-agent/tests/html.rs`.
- `crates/pi-coding-agent/tests/syntax_highlight.rs::all_189_named_grammars_preserve_multiconstruct_source`: all 189 grammar names accept the sample and preserve its text after rendering.
- `crates/pi-coding-agent/tests/syntax_highlight.rs::named_aliases_apply_literal_themed_tokens`: literal themed output for Rust, Python, and JavaScript aliases.
- `crates/pi-coding-agent/tests/syntax_highlight.rs::typescript_themed_output_and_aliases`: TypeScript keywords, JSX tag names, and `ts`/`tsx` equivalence.
- `crates/pi-coding-agent/tests/syntax_highlight.rs::go_themed_output_and_aliases`: Go keywords, strings, numbers, and comments; `golang` equivalence.
- `crates/pi-coding-agent/tests/syntax_highlight.rs::c_themed_output_and_aliases`: C declarations and `h` equivalence.
- `crates/pi-coding-agent/tests/syntax_highlight.rs::cpp_themed_output_and_aliases`: C++ declarations and header/source alias equivalence.
- `crates/pi-coding-agent/tests/syntax_highlight.rs::java_themed_output_and_aliases`: Java declarations and `jsp` equivalence.
- `crates/pi-coding-agent/tests/syntax_highlight.rs::json_themed_string_value_and_comment`: JSON keys, strings, numbers, literals, and comments.
- `crates/pi-coding-agent/tests/syntax_highlight.rs::yaml_themed_output_and_aliases`: YAML keys and values; `yml` equivalence.
- `crates/pi-coding-agent/tests/syntax_highlight.rs::ini_and_toml_themed_output`: sections, keys, and values in INI and TOML.
- `crates/pi-coding-agent/tests/syntax_highlight.rs::bash_themed_output_and_aliases`: Bash keywords, strings, arithmetic numbers, and comments; `sh`/`zsh` equivalence.
- `crates/pi-coding-agent/tests/syntax_highlight.rs::sql_themed_output`: SQL keywords, strings, numbers, and comments.
- `crates/pi-coding-agent/tests/syntax_highlight.rs::xml_themed_output_and_aliases`: XML tag names, attributes, values, and comments; HTML and other XML aliases.
- `crates/pi-coding-agent/tests/syntax_highlight.rs::css_themed_output`: CSS selectors, properties, numbers with units, strings, and comments.
- `crates/pi-coding-agent/tests/syntax_highlight.rs::markdown_themed_output_and_aliases`: headings, strong text, inline code, and Markdown alias equivalence.
- `crates/pi-coding-agent/tests/syntax_highlight.rs::diff_themed_output_and_aliases`: diff headers, additions, and deletions; `patch` equivalence.
- `crates/pi-coding-agent/tests/syntax_highlight.rs::ruby_themed_output_and_aliases`: Ruby keywords, strings, numbers, and comments; Ruby alias equivalence.
- `crates/pi-coding-agent/tests/syntax_highlight.rs::php_themed_output_and_aliases`: PHP keywords, strings, numbers, and comments; PHP version alias equivalence.
- `crates/pi-coding-agent/tests/syntax_highlight.rs::rust_themed_output_and_aliases`: Rust declarations and `rs` equivalence.
- `crates/pi-coding-agent/tests/syntax_highlight.rs::python_themed_output_and_aliases`: Python keywords, strings, numbers, and comments; Python alias equivalence.
- `crates/pi-coding-agent/tests/syntax_highlight.rs::javascript_themed_output_and_aliases`: JavaScript declarations and JavaScript alias equivalence.

## Known gaps (current cycle)

- [x] Caller adaptation and full compilation: workspace `cargo clippy --workspace --all-targets --all-features -- -D warnings` passes (2026-12-04) and the last full sandboxed suite passed 8665/8665 at `6d9e9bcb4`.
- [x] Mathematica and R grammars (callback-based) are omitted; their code renders unhighlighted. Approved gap 2026-10-22 (AGENTS.md).

## Out of scope

This UTF-16 slice does not add the two previously unsupported grammar callbacks or alter unrelated caller behavior.

Exact themed-output fixtures for the other 170 grammars and their aliases are out of scope; those grammars retain the all-189 named-language source-preservation requirement.
