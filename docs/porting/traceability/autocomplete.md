# autocomplete.ts traceability

Source: `packages/tui/src/autocomplete.ts` (793 lines). Rust: `crates/pi-tui/src/autocomplete.rs`.

## Exported symbols

| TypeScript export | Rust item | Tests |
|---|---|---|
| `interface AutocompleteItem` | `struct AutocompleteItem { value, label, description: Option<JsString> }` | `tests/autocomplete.rs` (29 tests); `tests/differential_autocomplete.rs` |
| `interface SlashCommand` | `struct SlashCommand { name, description, argument_hint, get_argument_completions }` | slash-command tests |
| `interface AutocompleteSuggestions` | `struct AutocompleteSuggestions { items, prefix }` | all suggestion tests |
| `interface AutocompleteProvider` | inherent methods on `CombinedAutocompleteProvider` | all tests |
| `class CombinedAutocompleteProvider` | `struct CombinedAutocompleteProvider` + `new`/`get_suggestions`/`apply_completion`/`should_trigger_file_completion` | `tests/autocomplete.rs`; differential |

## Branches

| TypeScript branch | Rust branch | Tests |
|---|---|---|
| `getSuggestions` reads `lines[cursorLine] \|\| ""` | `lines.get(cursor_line)` | differential empty line |
| `@` prefix extraction (quoted `@"..."` and token start) | `extract_at_prefix`, `extract_quoted_prefix`, `is_token_start` | quoted `@` tests, differential `@"my folder/"` |
| fuzzy file suggestions, `null` when empty | `get_fuzzy_file_suggestions` | fd tests, differential |
| slash command names (`spaceIndex === -1`) | `command_name_suggestions` | `/mod` tests |
| `d8a81ca04`: omit trailing CR/LF from the display hint before composing `hint — desc`; leave the stored hint intact | `display_hint` borrows the original UTF-16 hint in `command_name_suggestions` | `raw_autocomplete::slash_hint_trims_only_trailing_cr_lf_before_joining_description` (five composition cases); `select_list::slash_hint_description_fits_at_width_53` (upstream `/pr` row). Compared with the live TS provider and SelectList at `57306b4d8`, which retains this change. |
| slash commands after leading whitespace; command name replaces the full token at an interior cursor | `trim_start()` and `apply_completion` token-rest logic | `slash_commands_allow_leading_whitespace_and_replace_the_full_name`, `slash_command_arguments_allow_leading_whitespace` |
| forced file completion after an empty slash-command argument | `should_trigger_file_completion` uses `trim_start()` and preserves the trailing space | `forced_file_completion_is_allowed_for_an_empty_slash_command_argument` |
| completion replaces token text after the cursor when it matches the candidate suffix | `apply_completion` computes and removes `token_rest` | `applies_at_completion_by_replacing_the_remainder_of_the_path_token` |
| `fuzzyFilter` over command names | `fuzzy_filter` | differential command cases |
| command argument completions; empty array returns `null` without fallback | `CommandEntry::Command` callback branch | `slash_command_argument_completions...`, `empty_argument_completions...`, differential `/cd` |
| non-forced slash-argument text returns `null` | `if !options.force { return None }` | differential `/model arg` force on/off |
| forced absolute path after command argument | `extract_path_prefix(force)` | `absolute_paths_trigger...`, differential `/command /` |
| natural path triggers (`/`, `.`, `~/`, trailing space) | `extract_path_prefix` | differential `@.`, `./up`, `my` |
| `extractQuotedPrefix` unclosed-quote scan | `find_unclosed_quote_start` | quoted tests |
| path delimiter set `space tab " ' =` | `PATH_DELIMITERS` | quoted/space tests |
| `parsePathPrefix` `@"`, `"`, `@` forms | `parse_path_prefix` | quoted tests |
| `buildCompletionValue` quoting for spaces | `build_completion_value` | `"my folder"` tests, differential |
| root prefix detection and directory/file split | `get_file_suggestions` | `./up`, `./sr`, `my`, `hey /` |
| `readdirSync` failure returns `[]` | `fs::read_dir` error path | differential `/A` |
| OS filename bytes decode at readdir ingress | shared `pi_js_compat::node_fs::decode_node_path`; no native-JS-string projection | `raw_autocomplete::readdir_os_bytes_match_node_filename_decoding`: four real POSIX names (invalid/truncated UTF-8 and supplementary scalar) versus frozen source; baseline already GREEN, authority consolidation has no intended behavior delta |
| directory and symlink-to-directory detection | `file_type` + `metadata` follow | symlink tests |
| `./`, `~/`, absolute and relative completion paths | `relative_completion_path` | `./` tests, `~/` test, differential |
| directories-first + `localeCompare` sort | `compare_suggestions`, `locale_compare` | mixed-case fixture (`README.md`, `apple.txt`, `Zebra.txt`) differential |
| `expandHomePath` (`~/`, `~`) | `expand_home_path` + `home_dir` | home expansion test |
| scoped fuzzy query (`resolveScopedFuzzyQuery`) | `resolve_scoped_fuzzy_query` | `@../outside/a` tests |
| `scopedPathForDisplay` root vs base | `scoped_path_for_display` | scoped differential |
| fd query escaping, `--ignore-case`, option separator, scoped project-root `.gitignore`, and output path trimming | `build_fd_path_query`, `relative_project_scope`, `walk_directory_with_fd` | `fuzzy_queries_treat_options_regex_metacharacters_and_case_literally`, `scoped_fuzzy_queries_apply_project_ignore_rules_and_exclude_git`; existing real-fd differential |
| directory-first order when a quoted completion value ends in a quote | `compare_suggestions` checks `label` | `quoted_directories_sort_before_files` |
| command and path completion replaces the token remainder after the cursor | `apply_completion` token-rest handling | `slash_commands_allow_leading_whitespace_and_replace_the_full_name`, `applies_at_completion_by_replacing_the_remainder_of_the_path_token` |
| fd abort kills the child / late abort while pipe remains open | shared AbortSignal + kill_on_drop/start_kill; public fuzzy consumer rechecks aborted after walker completion | `autocomplete_close_abort`: actual fake-fd parent exits0 while its child holds stdout; prove parent reaped, abort, then release pipe; frozen/native baseline yields one item and aborted case yields none |
| fd output cleanup and `.git` exclusion | `walk_directory_with_fd` | hidden-path test |
| `scoreEntry` weights and directory bonus | `score_entry` | fuzzy ranking tests, differential |
| stable descending score sort and top 20 | `sort_by` + `truncate(20)` | differential |
| `applyCompletion` quoted-after-cursor adjustment | `adjusted_after_cursor` | quoted apply tests, differential |
| slash command application (`/name `) | `is_slash_command` branch | `apply_completion_for_slash_commands` |
| `@` application (space after files, none after directories) | `prefix.starts_with('@')` branch | apply tests, differential |
| command-argument vs plain file application cursor | trailing branches | differential `/cd s`, `src` |
| `shouldTriggerFileCompletion` | `should_trigger_file_completion` | trigger test |

## Behavioral notes

- Cursor positions are UTF-16 code-unit offsets in `JsString`, matching JavaScript slicing at realistic input boundaries.
- fd receives the source argument order: base directory, max results, file/directory types, follow, hidden, case-insensitive search, VCS-ignore mode, and `.git` excludes. Scoped queries inside the project search from the project root, use that root's `.gitignore`, pass `--` before the pattern, then pass the scope. `--full-path` is used when the query contains `/`. The returned scope is removed from display paths and `.git` path components are excluded.
- Node path semantics are reproduced by local POSIX `normalize`/`join`/`dirname`/`basename` ports, including `./` preservation and `~` display paths.
- Empty `description` is omitted (`None`), matching `...(item.description && {description})` and `fullDesc || undefined`.
- fd stdout is decoded lossily from UTF-8 and trimmed with the ECMAScript whitespace set, matching `setEncoding("utf-8")` and `String.prototype.trim`.

## Gaps / exclusions

- `SlashCommand.getArgumentCompletions` may return `Awaitable<...>` in TypeScript. The Rust callback is synchronous: `Fn(&str) -> Option<Vec<AutocompleteItem>>`. Async argument completion providers are excluded by the typed API (decision 2026-08-12). No caller in the ported tests uses an async callback.
- `localeCompare` uses the runtime's default locale (Node here: `en-US`). `locale_compare` reproduces its primary case-insensitive ordering and lowercase-before-uppercase tie-break for ASCII names; diacritics and other locale-specific collation weights are not reproduced. The differential fixture asserts mixed-case ASCII ordering only.
- `os.homedir()` uses `pi_js_compat::node_os::homedir`, including the passwd fallback when `HOME` is unset. If NSS lookup fails, the SystemError errno/code may differ from Node; see `node-os` traceability.
- POSIX directory-entry bytes use the shared Node-compatible filename decoder; its adversarial invalid-byte behavior is tested in `raw_autocomplete`.
- `applyCompletion` with an out-of-range `cursorLine`: TypeScript assigns `newLines[cursorLine]`, extending the array with holes. Rust leaves the line vector unchanged; the typed API requires a valid line index.
- Abort behavior uses the shared reason-bearing `AbortSignal`; the fd child is killed on abort and completion checks the signal before and after the walk. `autocomplete_close_abort` covers the child/pipe lifetime boundary; the frozen differential covers non-aborted results.

## Discrepancies

The 258073c32 delta fixed leading-whitespace slash completion, replacement of token text after the cursor, empty slash-argument file completion, escaped/case-insensitive fd queries, project-root `.gitignore` handling for scoped paths, `.git` exclusion, and directory-first ordering for quoted values. Each behavior has a native regression test; the existing real-fd differential passes. Sorting still uses the recorded locale approximation because the source delegates to locale-dependent `Intl.Collator`.

## Homedir throw/catch parity (2026-10-23)

`expand_home_path` and `resolve_scoped_fuzzy_query` return NativeNodeError through Result. Frozen getFileSuggestions and getFuzzyFileSuggestions catches consume those failures and return no suggestions. `differential_autocomplete::nss_home` forces getpwuid_r EIO in isolated source/native processes for `~/` and `@~/`; both return null without a panic. RED/GREEN logs: `/tmp/pi-rust-repin-lossless-interactive/autocomplete-home-{red,green}.log`.

## Child exit before stdout close (fixture repair 2026-12-02)

Holding the old `parent.pid` open and empty while the fd parent was alive reproduced the oracle's intermittent `fd parent did not exit before abort` error and the native reaping deadline. Node probed process group 0; on Linux the native check probed `/proc/stat` instead of the parent.

The fixture now renames complete PID markers into place. Both readers require positive PIDs, confirm the fd parent has been reaped, and check that the descendant still holds stdout before release. `autocomplete_close_abort::abort_after_parent_exit_but_before_stdout_close_matches_frozen` compares no abort, default abort, and the `false` reason against the pinned TypeScript module. Production code and fixture time limits are unchanged.

## Re-pin e731bb033 delta (2026-11-26)

Pin `e731bb033` adds `packages/tui/src/autocomplete-tokens.ts` (48 lines) and changes the 775-line `autocomplete.ts` to use its separator, token-end, wrapper, and token-start helpers. Rust keeps these helpers private in `crates/pi-tui/src/autocomplete.rs`; it uses the existing Unicode-17 CJK break table and the existing `regex` dependency for the Unicode punctuation category.

The port now splits path tokens on ECMAScript whitespace and CJK punctuation, recognizes `@` and paths after unmatched opening prose wrappers, retains wrappers that close inside the path, quotes paths containing any autocomplete separator, and replaces matching token text only up to the first whitespace or CJK punctuation after the cursor. `differential_autocomplete` covers the explicit punctuation set, additional CJK punctuation, Unicode whitespace, wrapper and quoted-path prefixes, and a CJK-punctuation suffix after the cursor. Verification is pending.
- Bug-hunt fix (w36): an empty `argumentHint` counts as absent (frozen truthiness), so no ` — ` separator. Test `empty_argument_hint_adds_no_description_separator`. Shared TS defect reported: selecting a different attachment at an interior cursor keeps the unmatched token remainder.

## Approved deltas 5893d781e and 9ef1b03bc (2026-12-03)

TS master after the `57306b4d8` pin adds `matchingTokenSuffixLength` to `autocomplete-tokens.ts`. When a path sits inside prose wrappers such as `(`, `[`, `` ` `` or nested `((`, `applyCompletion` replaces only the filename text before the closers and keeps the closers, even when the filename itself ends in the same punctuation. Approved as deltas without a re-pin (supervisor decision 2026-12-03). Rust: private `matching_token_suffix_length` in `crates/pi-tui/src/autocomplete.rs`. Proof: `tests/autocomplete.rs::path_completion_keeps_surrounding_wrappers` runs all 16 cases of TS `autocomplete-wrapped-path.test.ts` at `9ef1b03bc`; 14 failed before the port. On 2026-12-03, the matching TypeScript test passed 16/16 on Node 26.11.1. Its input, filename, and expected cursor-marked output triples matched the Rust fixtures in order; the TUI source and TS test matched `9ef1b03bc`.

