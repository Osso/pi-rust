# Coding-agent syntax-highlight — Q18 native UTF-16

Frozen source: `packages/coding-agent/src/utils/syntax-highlight.ts` at `57306b4d8442e673e1ec8020da9bf534002983ef` (unchanged from `258073c32`, verified by Git diff), `highlight.js@10.7.3`.

`mod.rs` owns the native formatter/options/error API and HTML renderer; `hljs.rs` interprets generated grammars over `JsString` and shared `pi_js_compat::js_regex::JsRegex`. The scalar Plain/Fancy engines and their regex translation module are removed, not retained as alternate paths. Immutable generated grammar metadata remains scalar; runtime code, captures, buffers, dynamic regexes, keywords and emitted HTML retain UTF-16 units without encoding.

| Frozen behavior | Native mapping | Proof |
| --- | --- | --- |
| highlight with a named language or alias | `highlight` / `highlight_html` | existing themed differential; all 189 generated grammar keys, raw HTML differential |
| empty/missing language selects auto | `HighlightOptions.language` | raw-unit differential with plaintext subset |
| explicit empty top-level auto subset selects plaintext only | `highlight_auto_internal(code, Some(&[]))` | common-pin `auto-empty-subset` differential (JSON input, explicit empty subset) |
| empty embedded sublanguage list selects default auto candidates | `process_sub_language` passes `None` to `highlight_auto_internal` | HTTP JSON-body differential matches the common pin for both `ignoreIllegals` values |
| nonempty unknown language throws Error | `Result<JsString, HighlightError>`; exact `message: JsString` | unknown scalar/raw language names; no escaped-text fallback or panic |
| registered name/alias lookup | `supports_language(&JsString)` via `resolve_language` and the shared key/alias index | existing supports cases, raw unknown names |
| legacy UTF-16 RegExp with `m` / `mi` | shared `JsRegex` directly | all-grammar differential; raw code in 19 languages/aliases and 5-language insertion matrix |
| text buffering, captures, zero-width advance | native `JsString` slices and single-unit advancement | lone high/low units, valid pairs, replacement character, mixed pairs; no scalar roundtrip |
| span stack, class extraction, formatter inheritance, dot/dash prefixes; apply formatter to each nonempty line separately | `render_highlighted_html`, `format_each_line` | multiline-token behavioral test, common-pin render differential, raw text/scopes, JS whitespace in attributes |
| inherited `constructor` scope identity | native identity formatter | existing ReasonML corpus and raw HTML scope case; preserved source behavior |
| HTML entities and consumed lengths | shared [HTML decoder](html.md), with bounded semicolon search and borrowed entity/numeric input | numeric surrogate/astral values, unit offsets and raw entity suffixes |

## Re-pin delta: multiline token formatting

The 258073c32 source formats each nonempty line in a highlighted text buffer separately. Rust keeps newlines outside formatter calls. `format_each_line` maps the UTF-16 newline-split iterator directly into `JsString::join`, without collecting the formatted lines into an intermediate vector. Each split line is an owned `JsString`; empty lines bypass the formatter, and joining restores the newline separators. `suite_interactive syntax_highlight::` passes 13 tests, including the multiline-token behavior case; the common-pin differential passes across the grammar corpus. Targeted clippy passes for `pi-coding-agent-base` and `pi-coding-agent`.

## Grammar integrity and performance

Regeneration from the current common pin produces byte-identical `grammars.json`: SHA256 `19d873f14576410c388f4d6518ca1fcddb37c6b3d2d4d5839a9415c9520742ac`. Guarded generator proof: `/tmp/pi-rust-repin-lossless-js-libs/highlight-grammar-integrity.log`.

Debug-build first compile+match times on the same multi-construct snippet, grammar order and host (not a benchmark guarantee):

| Grammar | Shared native regex | Previous Plain/Fancy engine |
| --- | ---: | ---: |
| Swift | 78.34 ms | 405.07 ms |
| Gauss | 174.31 ms | 3416.34 ms |
| PostgreSQL | 247.21 ms | 1643.09 ms |
| PowerShell | 107.16 ms | 247.09 ms |
| SAS | 91.63 ms | 65.11 ms |

New all-189 differential: 4.63 s including TS oracle; previous engine's native all-189 loop: 16.05 s. SAS's bounded slowdown is reported, not hidden behind an alternate matcher.

## Grammar registry

`grammar_file` lazily deserializes the generated grammar list. `language_index` lazily builds a single map of borrowed names to `LanguageEntry` references: aliases are inserted in registration order (last registration wins), then canonical keys are inserted (canonical names take precedence over aliases). `resolve_language` lowercases scalar names before lookup; names containing unpaired surrogates cannot match. Language support checks, named highlights and named embedded highlights share this resolution path; auto-detection tie-breaking reads `superset_of` from the same index.

Each `LanguageEntry` owns its own `OnceLock<CompiledLanguage>`. Compilation occurs on the first call to `entry.compiled()`; subsequent highlights through the canonical key or any alias of that entry borrow the same compiled grammar. Name resolution alone does not compile a grammar.

Default auto-detection iterates `grammar_file().languages` directly in generated registration order, without building a separate list of names or iterating aliases. An explicit subset resolves its names in subset order, omitting unknown names. Both paths call `highlight_auto_candidate`, which excludes `disable_autodetect` entries before requesting their compiled grammar. That exclusion applies only to auto-detection, not explicit named highlights.

## Grammar compilation

`compile_mode_contains` borrows the mode's child slice. `compile_child_list` traverses that slice directly, flattens nested groups in their listed order, and appends compiled mode indices to the result. A `"self"` reference appends the current mode's index. Ordinary mode references borrow their definitions from `LanguageEntry.defs` for recursive compilation. `compile_mode_starts` also borrows the referenced definition and compiles it with the enclosing mode's parent argument.

For a child with variants, `compile_variants` traverses the listed variants in order and appends each compiled variant index in place of the base mode. `CompileContext.variant_ids` assigns one synthetic ID per `(base.id, variant.id)` pair for the language compilation. `merge_variant` builds an owned definition with that ID.

`compile_mode` memoizes indices by definition ID and, for modes that depend on their parent through `ends_with_parent` or `starts`, the parent index. It inserts the index before recursive compilation and publishes partially compiled mode metadata, bounds, illegal rules and keywords before traversing `contains`. Cyclic references can reuse that index and read the partial mode. Compilation then completes the child list, records `begin_rule_count` from its length, and sets `starts` and matcher rules at the same index. Each compiled `Rule` owns an `Arc<JsRegex>` handle obtained through `compile_cached_regex`.

In both JavaScript and TypeScript, `grammars.json` defines mode 6 with begin `` html` `` and `starts` reference 7. Mode 7 embeds XML and contains mode 8 (`subst`, from `${` to `}`); mode 8 in turn contains mode 6. For this `6 -> starts 7 -> contains 8 -> contains 6` cycle, the matcher for mode 8 must use the original begin pattern `` html` `` for mode 6, not a default or empty begin read from a temporarily vacated compiled-mode slot.

Regression fixtures: `lossless_syntax_highlight::frozen_multiline_template_literal_typescript` and `lossless_syntax_highlight::frozen_multiline_template_literal_javascript` compare raw HTML against the frozen source for a multiline template with `${42}` followed by a separate `const` declaration. `differential_write_render_sequence::write_streaming_preview_matches_frozen_component_history` includes a `template.ts` write-stream sequence whose next update completes `${` on the second line, closes the template, and adds the following declaration. These are fixture descriptions, not recorded pass results.

Keyword compilation borrows keyword definitions and uses an explicit keyword dictionary before considering `beginKeywords` defaults. Native modes compile a keyword matcher only when the resulting dictionary is nonempty, unlike highlight.js, which eagerly compiles `keywordPatternRe`. This optimization is scoped to the generated grammars, not arbitrary highlight.js mode definitions.

## Variant inheritance

Pinned highlight.js 10.7.3 `lib/core.js:70–82,1201–1205` expands variants with `inherit(mode, { variants: null }, variant)`. `inherit` copies properties in argument order: an explicitly present `null` or empty array replaces the base value; an omitted property leaves the base value intact. `oracle/hljs-grammar-gen.mjs` preserves these distinctions in `grammars.json` through its own-key iteration and null/array serialization. The generated mode IDs below are local to each language.

| Grammar and pinned source | Generated base / variant IDs | Observable behavior |
| --- | --- | --- |
| JavaScript and TypeScript, `lib/languages/{javascript,typescript}.js:462–481` | Base 40 (`className: "params"`); variant 42 explicitly has `className: null`, `skip: true`; variants 41 and 43 omit `className` | Empty arrow-function parameters have no `params` span; nonempty parameter variants inherit the scope. |
| Elixir, `lib/languages/elixir.js:124–164` | Base 1 (`className: "string"`, `contains` refs 2–3: escape and substitution); uppercase `~S` variants 44–47 explicitly have `contains: []`; ordinary quoted variants 42–43 and 48–49 omit `contains` | Uppercase string sigils retain literal interpolation text; ordinary strings retain the inherited interpolation and escape rules. All these variants inherit the string scope. |

Previously, native variant merging treated null class names and empty child lists as omitted properties, retaining the base scope or child rules. `ModeDef` now uses `present_or_empty` for `class_name` and `contains`: omission deserializes to `None`, while explicit null becomes `Some` of the empty default and an explicit empty array becomes `Some(vec![])`. `merge_variant` selects the present variant value before the base value. `compiled_mode_metadata` removes the empty class name before emitting spans; `compile_mode_contains` traverses an explicitly empty list without inheriting any child rules.

Raw-HTML differentials in `crates/pi-coding-agent/tests/lossless_syntax_highlight.rs` exercise both override and inheritance in the same input: `frozen_variants_clear_arrow_parameter_scope` compares `const f = () => 42; const g = (x) => x;` for JavaScript and TypeScript; `frozen_variants_clear_elixir_interpolation` compares `a = ~S"#{true}"; b = "#{true}"` for Elixir. These fixtures cover the concrete variants above, not arbitrary variant-property overrides.

## Shared input and rule selection

Named highlighting and top-level auto-detection each create one `Arc<JsString>` from the input. `highlight_compiled` and `Highlighter` borrow that handle. In `exec_from`, each rule searches the same UTF-16 buffer with [`JsRegex::captures_from_shared`](js-regex.md), without a full input clone per rule.

`build_rules` orders child begin rules in `contains` order, then the end rule and the illegal rule when present. `exec_from` scans from the requested rule index and retains the match with the earliest UTF-16 start offset. A later rule replaces the retained match only if it starts strictly earlier, preserving rule priority at equal positions. Once a match starts at the requested input offset, the scan stops: no subsequent rule can start earlier. The scan retains the winning rule and its capture result, then materializes only the selected lexeme as `MatchInfo.text`. `MatchInfo.first_group` holds an optional UTF-16 range rather than owned capture text. `exec_matcher` retains the existing resume scan: if a nonzero rule index yields no match at the current input offset, it restarts from rule zero at the next input unit.

`Highlighter` scans the active mode's compiled rules directly, without a per-run matcher regex vector or per-mode matcher state map. The run owns one `next_rule` index and one `resume_scan` flag. `exec_matcher` uses the precomputed `begin_rule_count` to reset the index when it reaches the end of the begin rules. `next_match` resets the index for every fresh scan; only an ignored begin with a nonzero next rule requests a same-position resume, without changing the active mode. An ignored begin with a zero next rule consumes one input unit instead. In Bash, `#!/bin/bash` at the start of the input (byte and UTF-16 offset zero) takes the shebang rule. The same text on a later line is rejected by the shebang callback, and the resumed scan takes the comment rule at that position.

The empty begin/end guard stores only the previous empty begin's UTF-16 offset, not its match text. An empty end at the same offset appends one input unit if available and advances by one. After the scan finishes normally, `run` appends the remaining input to the mode buffer and flushes it through `process_buffer` before rendering HTML.

`highlight_auto_internal` passes the same shared input to every eligible default or explicit-subset candidate through `highlight_auto_candidate`. The plaintext emitter and rendered results still own their output text. For embedded languages, `process_sub_language` takes the accumulated mode buffer and moves it into a new `Arc`; named embedded highlights use that buffer directly, and embedded auto-detection shares it among its candidates.

Dynamic `end_same_as_begin` regex handles reside in the separate per-run `end_overrides` map, keyed by mode index; a `starts` mode inherits the override when applicable. They do not modify the compiled matcher rules. `end_of_mode` selects the override or the compiled mode's end regex and uses [`JsRegex::matches_prefix`](js-regex.md) over borrowed UTF-16 suffix units. Recursive parent-mode checks receive the same suffix as independent regex input, preserving the semantics of `^`, word boundaries and lookbehind without exposing the preceding source text.

## Rejected closing matches

The `end_same_begin` callback records the first capture range when present. `end_same_end` compares the opening and closing delimiter units directly in the same highlight input, rejecting the closing match if either required range is absent or the units differ. An empty capture is a present, zero-length range, distinct from an absent capture; distinct unpaired surrogates remain distinct units.

In the pinned highlight.js 10.7.3 `lib/core.js:1840–1841`, `doEndMatch` returns `NO_MATCH` if no mode accepts the candidate end. `processLexeme` (`1929–1934`, `1965–1966`) then appends the entire matched lexeme to the current `modeBuffer` and returns its UTF-16 length. A rejected closing match remains literal text in the current mode; it neither closes the mode nor discards the matched text.

The differential cases in `crates/pi-coding-agent/tests/differential_syntax_highlight.rs` exercise this with `ignoreIllegals=true`. Before the fix, Rust dropped the text listed below (`target/closing-delimiter-red.log`). After the fix, all three cases match the pin. `frozen_cpp_raw_string_preserves_rejected_closing_delimiter` also checks raw HTML containing an unpaired UTF-16 unit inside the rejected delimiter.

| Case | Text retained by the oracle |
| --- | --- |
| C++ raw string | `)other"` inside `R"tag(one)other" two)tag"` |
| Bash heredoc | `first word` and `second word` before the closing `EOF` |
| LaTeX `\verb` | `a+b` inside `\verb\|a+b\|` |

## Auto-detection and embedded languages

Verified against the common pin's `node_modules/highlight.js` version 10.7.3 (`package.json`):

- `lib/core.js:2090ff`, `highlightAuto`: `languageSubset || options.languages || Object.keys(languages)`. JavaScript treats `[]` as truthy, so a direct `highlightAuto(code, [])` evaluates no language candidates and returns escaped plaintext with relevance zero. An omitted or null subset instead uses configured languages or the registered languages. Native `highlight_auto_internal` preserves the distinction between `Some(&[])` and `None` (default generated grammar candidates).
- `lib/core.js:1690–1710`, `processSubLanguage`: an empty mode buffer returns immediately. A named embedded language uses `_highlight` with `ignoreIllegals=true` and its continuation; a list uses `highlightAuto(modeBuffer, top.subLanguage.length ? top.subLanguage : null)`. Thus an empty embedded list requests default auto-detection, not plaintext-only. Auto candidates use `ignoreIllegals=false` independently of the outer highlight call. Native `process_sub_language` implements this distinction at the embedded call site.
- `lib/languages/http.js` sets `starts: { subLanguage: [], endsWithParent: true }` after the blank line separating headers from the body. The HTTP response fixture in `crates/pi-coding-agent/tests/differential_syntax_highlight.rs` uses `Content-Type: application/json` and body `{"answer": 42, "ready": true}` with outer `ignoreIllegals=true` and `false`. Both exercise default embedded auto-detection rather than an empty candidate set; the header does not select JSON explicitly. Before `7aea829db`, both comparisons failed because the body had only default styling. Both now match the pin for attribute names, the number and the literal; the `auto-empty-subset` case separately matches top-level plaintext.

## Keyword match traversal

`process_keywords` uses [`JsRegex::for_each_match_range`](js-regex.md) over the borrowed mode-buffer units. Case-sensitive dictionary lookup uses the matched unit slice directly; case-insensitive lookup lowercases the matched text. Each dictionary hit adds its relevance score, including `_`-prefixed kinds, which emit no span. The emitter flushes contiguous unstylized runs between styled keywords, retaining unmatched text, non-keyword matches and `_`-prefixed hints together. If no styled keyword advances the plain-text cursor, the emitter receives the owned buffer directly.

## Fractional keyword relevance

Bug record: highlight.js 10.7.3 `lib/core.js:799–806,1675,2020,2099–2117` parses explicit keyword scores with `Number(providedScore)`, adds their fractional values to relevance, then floors the total before auto-detection ranking and tie-breaking. The loaded `grammars.json` Erlang mode 23 contains `-module|1.5` and `-include|1.5`. Integer-only keyword scoring lost these fractions.

Verified with the frozen engine and the explicit subsets used in `differential_syntax_highlight.rs`:

| Input (escaped newline) | Subset order | Frozen result |
| --- | --- | --- |
| `-module(example).\n-include("foo.hrl").` | Haml, Erlang | Erlang (6), Haml (5) |
| `-module(example).` | Haskell, Erlang | Haskell (2), Erlang (2); subset order breaks the tie |

`target/fractional-highlight-red.log` records the first case selecting Haml-style output instead of Erlang directive highlighting. The second case guards against ranking unrounded totals.

Bug record: `do` is not among the 11 common keywords in frozen highlight.js 10.7.3 and defaults to relevance 1, not 0. With this correction, the explicit Haskell auto-detection candidate beats plaintext for `main = do\n  action`; differential fixture `auto-haskell-do-contributes-relevance` in `crates/pi-coding-agent/tests/differential_syntax_highlight.rs`.

## Renderer span parsing and formatter resolution

Source audit: `syntax_highlight/mod.rs` against frozen `syntax-highlight.ts`. Opening spans require `<span` followed by `>`, space, tab, LF or CR and consume through the first `>`; closing spans match exactly `</span>`. `span_formatter` uses the frozen quoted-class regex and splits the captured UTF-16 units on shared JS whitespace (`pi_js_compat::string::is_js_whitespace_unit`). The first `hljs-` class wins even if its suffix is empty; an empty scope selects no formatter rather than trying later classes.

`scope_formatter` tries the exact scope, then the prefix before the first dot, then the prefix before the first dash. Prefix boundaries are located on raw units; each candidate independently uses checked `String::from_utf16` and `theme.get`, so an invalid full scope does not prevent a valid prefix lookup. The inherited `constructor` identity is preserved.

`render_highlighted_html` starts with the borrowed default formatter. At each opening span it flushes text, pushes the current resolved formatter reference (including `None`), and selects the new scope's formatter or inherits the current one. At each closing span it flushes and restores the saved reference if present. `flush_text` receives the resolved reference directly: no formatter `Arc` clone, theme-map scan or open-scope scan per flush. Nonempty lines are formatted separately; empty lines and newline separators are retained.

## Raw HTML emission

`render_node` writes span tags and escaped text into one UTF-16 buffer. Keyword and mode-buffer flushes move their owned strings into text nodes. Plaintext auto-detection, illegal results and safe-mode results use the same escaping routine to produce standalone HTML. `raw_html_preserves_utf16_around_adjacent_escaped_characters` checks all five escapes and unpaired surrogates through both explicit plaintext and auto-detection.

## Proof ledger and boundaries

`/tmp/pi-rust-repin-lossless-js-libs/` contains `red-highlight.log` (old scalar API replaces a TS-created lone surrogate), `green-highlight-initial.log`, `green-highlight-expanded.log`, `highlight-development-suites1.log` (23 tests, including the existing all-189 and themed differentials), and `highlight-baseline-wall-time.log` (temporary old-engine benchmark). All runtime proofs use the mandatory runner; standalone harness uses the actual worktree sources because unrelated coding-agent lanes block the crate. `green-highlight-final-suites.log` covers the final source (24 tests across six dedicated suites, including direct raw HTML/entity APIs and all 189 generated grammars); all PASS, with no compiler warnings. The frozen oracle intentionally logs three unknown-language diagnostics to stderr.

Behavioral mutants `mutant-highlight-replace-surrogates.log`, `mutant-html-reject-surrogate.log`, `mutant-unknown-language-message.log` all fail runtime differential assertions. Restored before commit. No lint, independent integration, or Q18 acceptance claim is made here.

## Explicit gaps

- The pre-existing grammar generator excludes **Mathematica** (`SYSTEM_SYMBOLS_SET` callback) and **R** (`beforeMatch` compiler callback). Frozen regeneration reports both; 189 serialized grammars are not the complete highlight.js registry. The user approved this gap on 2026-10-22: Mathematica and R code renders unhighlighted (see `AGENTS.md`).
- External caller adaptation and full coding-agent compilation belong to parent integration. The caller is `modes/interactive/theme/mod.rs`; both highlight functions now return `Result`.
- This bounded corpus proves the listed behaviors, not every possible grammar/input combination.
- Bug-hunt fix (w31): alias lookup matches a canonical key first, then the last registered alias (`ls`→LiveScript, `c`/`h`→C); differential `alias-*` cases. Unknown-language stderr diagnostic from `hljs.highlight` is unreachable from built-in callers (they validate first): recorded gap.
