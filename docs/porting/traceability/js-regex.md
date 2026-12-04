# Shared raw ECMAScript regex adapter

Rust authority: `crates/pi-js-compat/src/js_regex.rs`. Validation's `pi-ai/utils/validation_regex.rs` is a re-export, not a second implementation. Dependency origin, exact patch and retirement: [dependencies](../../dependencies.md).

| Export/branch | Proof |
|---|---|
| `JsRegex::new` | legacy UCS-2 construction/matching; frozen worker regex matrix |
| `JsRegex::unicode` | explicit Unicode mode merges valid pairs but retains unmatched units; pair-versus-unit assertions |
| `JsRegex::with_flags` | raw pattern units become u32 code units in legacy mode, decoded code points in Unicode mode; `i`/`iu` canonicalization corpus |
| `JsRegex::is_match` | direct regress native `find_from_ucs2` or `find_from_utf16`; no scalar encoding of pattern/haystack |
| `JsRegex::captures_from_shared` | `shared_capture_search_preserves_utf16_offsets_and_groups`: legacy, `u` and `v` start offsets, numbered/named groups, unmatched group and capture access after dropping the caller's input handle |
| `JsRegex::captures_iter` | `owned_capture_iteration_and_callbacks_preserve_raw_match_order`: owned captures survive the regex and original text; legacy, `u` and `v` modes preserve code-unit ranges and empty-match progress |
| `JsRegex::replace_all_with` | Same test proves callback order and retained captures; `native_capture_ranges_groups_and_replacements_match_node_regexp` compares replacement output with Node |
| Constructor failures | regress error contract retained for validation; worker independently classifies/formats tested V8 failures, listed in [worker trace](worker-matching.md) |

## Borrowed input prefix matching

`JsRegex::first_match_range(&self, units: &[u16]) -> Option<Range<usize>>` returns the first group-0 range relative to the borrowed slice (legacy `find_from_ucs2`, `u`/`v` `find_from_utf16`, starting at zero), without an owned capture wrapper. `matches_prefix` checks that range's start is zero; `is_match` uses the same first-match search. The slice is independent regex input: anchors (`^`), word boundaries and lookbehind use its context. ANSI suffix splitting uses this API on the last 256 units; the [raw ANSI differential](ansi.md) exercises window-relative offsets, including windows that bisect surrogate pairs.

## Borrowed whole-match range visitor

`JsRegex::for_each_match_range` visits group-0 UTF-16 ranges in search order over a borrowed unit slice. It delegates iteration to `find_from_ucs2` in legacy mode and `find_from_utf16` in `u`/`v` modes, retaining the backend's mode-specific zero-width advancement. It neither collects matches nor constructs owned capture wrappers; the backend may still allocate capture storage.

## Shared input capture lookup

`captures_from_shared(&Arc<JsString>, start)` searches the existing UTF-16 units directly with regress. Unicode mode normalizes a start inside a valid surrogate pair to the pair's first unit; legacy mode retains the supplied offset. A successful search stores the match ranges and an `Arc` handle to the input. Numbered and named capture lookup clones only that handle; `JsMatch::text()` materializes the selected UTF-16 slice. `captures_from` delegates through a newly shared input. Callers that search multiple rules against an existing shared input do not clone the full input for each rule.

Concrete Node comparisons: 616 frozen-worker regex/literal cases; 512 `i`/`iu` literal/class/range/word-class/backreference cases with long-s, Kelvin, dotless-i, raw unmatched units and pairs. The guard-free Unicode folding path is unchanged. These tests do not prove all ECMAScript syntax/diagnostic branches. Parent validation integration remains a separate compiler-blocked proof obligation.
