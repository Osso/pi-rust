# Coding-agent paths

Frozen source: `packages/coding-agent/src/utils/paths.ts` at `258073c32c31095f6c887f64585f3820893aa130` (108 lines). Native implementation: `crates/pi-coding-agent-base/src/utils/paths.rs`. [Node file-URL contract](../../specs/node-file-url.md).

## Export and branch map

| Frozen source | Native behavior | Current-pin proof |
|---|---|---|
| `PathInputOptions:9–20` | Owned native UTF-16 home; trim/Unicode spaces/one @/default-on tilde options | `paths` options tests; `differential_paths`; `lossless_paths` native-home matrix |
| `canonicalizePath:28–34` | Real filesystem walk; source catch returns exact original input on any failure | `differential_paths_boundaries::canonical_paths_follow_real_files_symlink_chains_and_source_catch_boundaries`:18 real file/directory/relative/absolute/chained/dangling/cyclic/raw-byte/socket/NUL/empty/root histories; `lossless_paths` four existing replacement-name/symlink histories |
| `isLocalPath:41–48` | JS trim; case-insensitive npm/git/github/http/https/ssh scheme exclusions; `file:` remains local | `paths`, `differential_paths`, `lossless_paths`; ordinary names, file URLs, uppercase protocols and raw units |
| `normalizePath:57–79` | Exact order: optional trim, Unicode spaces, one @, eager home lookup when expansion enabled and home not supplied (even without a tilde); explicit empty home is valid, bare `~` returns it and `~/child` joins it as `child`, literal file:// conversion | `paths`, common-pin `differential_paths`, native-unit `lossless_paths`; HOME-unset and forced NSS failure process proof in `differential_render_home` ([shared home authority](node-os.md)) |
| `resolvePath:81–85` | Normalize input before default-option base normalization; absolute/relative POSIX resolve | Common-pin `differential_paths`, `lossless_paths` wrapper matrix and Node POSIX matrix; deleted-cwd propagation covered by `differential_read_classification` and `differential_render_home` |
| `shortenHomePath` (added at e731bb033) | Resolve a nonempty relative home against the process cwd; when both home and target are absolute, no cwd lookup is needed. Compare normalized UTF-16 components at directory boundaries; return the original input for relative paths, empty homes, and paths outside home (distinct from loaded-resource display) | `tests/render_utils.rs` and `tests/lossless_paths.rs` fixtures below, including the deleted-cwd error boundary |
| `getCwdRelativePath:87–96` | Explicit cwd lookup; resolved cwd/path; reject .., ../ and absolute escape; empty result becomes . | `paths`, `differential_paths`, `lossless_paths`: descendant/same/ancestor/sibling/dot-prefix/raw-unit paths |
| `formatPathRelativeToCwdOrAbsolute:98–101` | Relative within cwd, otherwise absolute; POSIX slash output | Same common-pin matrices; absolute and relative raw-unit output |
| `markPathIgnoredByCloudSync:103–118` | Linux setfattr exact argv; ignored stdio and returned spawn errors/status; synchronous validation throws through Result | `differential_paths_boundaries`: actual-source/native NUL TypeError; real private subprocess exit23, missing executable and ENOEXEC. Exact argv/stdin EOF/raw-unit UTF-8 conversion; no child stdout/stderr leakage. Frozen package-manager caller1893 / native `ensure_npm_project` mechanically propagates original native error |

## Re-pin delta: scheme matching

The 258073c32 source uses a case-insensitive scheme regex for `isLocalPath`. Rust now checks the ASCII scheme prefix without changing the retained JS trim behavior. The focused path test covers uppercase and mixed-case schemes. `suite_core_4 paths::` passes 11 tests and the common-pin differential passes. Targeted clippy passes for `pi-coding-agent-base` and `pi-coding-agent`.

## Re-pin delta: shorten only home-directory descendants

VERIFIED (e731bb033 diff, commit `c2ae840a1`): `shortenHomePath` replaces the home prefix only at a directory boundary. Rust adds `shorten_home_path` and routes tool rendering through it. The focused test covers `/home/alex`, descendants, `/home/alex-other`, `/home/alexander`, relative paths, and a normalized descendant. `suite_interactive differential_render_utils::` passes 1 test against the pinned source.

## Relative-home correction

The pinned source calls Node `relative(homeDir, path)` after excluding an empty home and relative input. The prior Rust comparison normalized a relative home without resolving it against cwd, so `homeDir="."` failed to abbreviate a file under cwd. Resolve the home first, consulting cwd only for a relative home; when both paths are absolute, no cwd lookup is needed. Compare the resolved paths at a directory boundary, including root. Equality yields `~`; a descendant yields `~/` plus the normalized suffix. Outside paths retain their original spelling, including dot segments. The comparison and suffix use raw UTF-16 units, including unpaired surrogates. Cwd lookup errors propagate explicitly.

VERIFIED: The relative-home and live-symlink fixtures failed before their fixes and passed afterward. The focused run covered 42 tests; strict library Clippy passed for all four changed crates (`target/verify-relative-home-paths.log`).

- `tests/render_utils.rs::relative_home_is_resolved_from_the_process_directory`: cwd equality and descendants with `.`, an unrelated absolute path with dot segments, and root-home shortening. The existing `shorten_home_path_only_abbreviates_directory_descendants` retains absolute-home cases. `only_relative_home_needs_a_readable_cwd` removes the child's working directory and checks the native cwd error record, absolute-home success and the relative-input early return.
- `tests/lossless_paths.rs::relative_home_labels_match_frozen_without_changing_outside_paths`: seven comparisons through `oracle/coding-agent-paths-oracle.ts`, including relative home names, trailing slash, an unpaired surrogate in a descendant, parent escape, sibling prefix, a literal `..name` component, and root home. The existing Node POSIX raw-component matrix also covers `relative_path`, which now compares borrowed component slices and writes the result directly as UTF-16.
- `tests/differential_paths.rs::coding_agent_paths_matches_the_pinned_typescript_source`: the test now owns its `TempDir` through both implementations' calls. Previously the directory was removed when the case builder returned, so existing-file and symlink cases could both exercise the failure-to-original branch instead. The fixture now also asserts the resolved symlink target and unchanged dangling link explicitly.

Contract: [Tool-rendered paths](../../specs/tool-render-paths.md).

## Lexical checks and error precedence

The `d53e21f39` fixtures `local_path_detection_trims_js_whitespace_and_matches_only_ascii_schemes` and `lexical_path_options_preserve_order_and_unmatched_units` check JS whitespace, scheme matching, transformation order, the exact Unicode-space replacement set, raw UTF-16, and disabled tilde expansion. The expanded `tests/lossless_paths.rs::native_posix_path_helpers_match_node_with_raw_components` matrix compares normalize, join, resolve, relative, dirname, basename, absolute detection and extension extraction with Node for every base/input pair. Cases include empty/root paths, repeated and trailing separators, relative parents, absolute tails, dot names, multiple suffixes, literal backslashes, supplementary Unicode and unpaired UTF-16 surrogates.

The deleted-cwd child in `tests/render_utils.rs::only_relative_home_needs_a_readable_cwd` now also checks error precedence: `getCwdRelativePath` reports the cwd error before processing `file:///bad%2Fname`, whereas `formatPathRelativeToCwdOrAbsolute` reports `ERR_INVALID_FILE_URL_PATH` first. The latter resolves the file with the supplied base before resolving cwd for display. Inside-directory selection uses normalized UTF-16 components, not a bare string prefix. The child passed in `target/verify-relative-cwd.log`.

VERIFIED: Node `relative` compares the raw operands for equality before resolving either operand or reading cwd. With cwd deleted, `relative("x", "x")` and `relative("", "")` return `""`; `relative("x", "./x")` throws `ENOENT` from `uv_cwd`, and `relative("/x", "/y")` returns `"../y"` (`target/node-relative-equal-deleted-cwd.log`). The pre-fix native `relative_path` read cwd for equal relative operands: the extended `only_relative_home_needs_a_readable_cwd` failed when unwrapping the result (`target/relative-equal-cwd-red.log`, 0 passed, 1 failed). VERIFIED at `aea1a4478`: the deleted-cwd tests and all 7,688 native POSIX comparisons passed, as did strict library Clippy for both changed crates (`target/verify-relative-cwd.log`).

See [loaded-resource display](loaded-resources-format.md) for its different empty-home and relative-input rules, and for package short paths that explicitly resolve both operands before calling `relative`.

## Shared Node file-URL authority

`pi_js_compat::node_url::FileUrl` owns file-host/path states, separators, initial drive roots, encoded dot shortening, leading empty segments, query/fragment separation, URL error serialization and strict UTF-8 percent decoding. The base caller's existing `url::Url` dependency validates/normalizes only the host. It never supplies a pathname. There is no new dependency or alternate pathname route.

`differential_paths_boundaries` compares exact parsed results and error fields with the unchanged frozen module delegating to actual Node:29 fixed URL cases and1,250 adversarial cases (24 hosts ×52 paths +2 raw-unit cases). Cases include localhost normalization, IPv4/IPv6/invalid/Unicode hosts, authorities with credentials/ports/drives, repeated slash/backslash, initial/noninitial colon/bar drives, dot encodings, %3A/%7C round trips, malformed UTF-8/percent escapes, encoded slash precedence, NUL, raw Unicode, query/fragment serialization and USV input errors.

Commit `31b0635ad` retains the case-insensitive `%2F` check across the normalized pathname *before* strict percent/UTF-8 decoding. An encoded slash takes precedence over malformed percent escapes regardless of their order; decoding occurs once, so `%252F` produces literal `%2F`. Query and fragment are excluded from both the slash check and decoded path, but are included in the serialized `input` property of `ERR_INVALID_FILE_URL_PATH`, with component-specific escaping. That commit expanded the fixed URL fixture to 32 cases: the three added comparisons in `file_url_errors_preserve_frozen_names_messages_and_properties` exercise `/bad%xx/also%2Fbad` (precedence with malformed escape first), `/tmp/a%252Fb?ignored%2F#ignored%2f` (single decoding and suffix exclusion), and `/tmp/é %2fb?query=' snow'#尾` (lowercase slash and serialized path/query/fragment error fields). The Node oracle compares the complete success or error objects.

Commit `193848dc7` returns the normalized pathname directly when it contains no percent sign, after host validation. Commit `0c1b25366` normalizes file URLs in one pathname buffer: it strips URL tabs/CR/LF, borrows authority/path input, splits both slash and backslash, recognizes encoded dot segments case-insensitively, preserves empty segments and initial drive roots, and retains the terminal separator after a dot segment. These are Node file-URL rules, not POSIX `node_normalize` rules: POSIX treats backslashes and percent escapes literally and collapses repeated slashes. The fixed fixture now contains 37 cases; the five additions cover authority drive with suffix, authority drive with backslashes and mixed dot encodings, a noninitial drive after a leading empty segment, a drive reached after parent removal, and an ordinary name containing `%2E` with a Unicode segment and encoded parent. All 37 fixed cases and the host/path matrix matched pinned Node v26.11.1 in `target/verify-path-storage.log`.

POSIX `node_normalize` (`df0ddd8b2`) introduced borrowed UTF-16 component slices; the historical run above passed its then-current path matrix. The shared `normalize_posix_paths` now consumes borrowed components across `node_normalize`, `node_join` and `resolve_posix`, without constructing temporary combined paths. It writes the result directly, deciding whether to retain the trailing separator during construction rather than recopying the normalized result. Join preserves the last nonempty input's trailing separator; resolve omits it except for root, ignores preceding paths when the tail is absolute, and obtains cwd only when neither input is absolute. `node_dirname`, `node_basename` and `node_extname` share `basename_range` over borrowed UTF-16 units; extension extraction does not allocate an intermediate basename. VERIFIED: At `49823e445`, 28 focused path and consumer tests passed (`target/verify-posix-components.log`). After extracting the component-reduction loop at `b2cc9db14`, all 7,688 POSIX results still matched Node (31 inputs × 31 bases × 8 operations); strict all-features library Clippy passed (`target/verify-path-reduction.log`). No latency measurement was taken.

The original url2.5.8 pathname parser removed leading empty segments and used obsolete drive behavior. Two attempted adapters failed new cases and were removed, not retained as fallbacks. Expanded matrix RED also proved Node's encoded-slash `input` is the serialized URL, not the raw input, and nonlocal hosts remain invalid even with a first drive path. Those behaviors are now literal, not altered as source bugs.

## Explicit gaps and exclusions

| Case | Disposition |
|---|---|
| Windows-only tilde/backslash/path/URL branches | Approved platform gap (AGENTS, 2026-10-22). POSIX behavior is proven; no Windows runtime claim. |
| macOS-only two-xattr invocation branch | Literal port through the same `spawn_sync`, inspected but not executable on Linux. Main approved this platform-proof gap2026-10-24; it does not prevent module-row closure. |
| Host IDNA verdict differences | Main permits tested differences to be recorded as gaps rather than adding IDNA. None observed in the current matrix. |
| NSS failure errno/return-code mismatch | Existing approved [node-os gap](node-os.md); success paths exact. |
| Invalid runtime option/input types | Existing typed-core exclusion. Raw UTF-16 strings remain represented exactly until the actual URL/filesystem/process boundary. |

`normalizeWindowsShellPath` and `getFileRevision` are absent from the frozen module and absent from the current Rust workspace. No old-only export or revision helper remains. No newly discovered frozen logic bug is changed or silently reclassified.

## Proof ledger

Logs and exact command/revision scope: `/tmp/pi-rust-repin-core-tools/ledger.md`.

- `paths-boundaries-red.log`: actual-source cloud NUL and leading-slash RED before fixes.
- `paths-url-adversarial-first.log`:41 exact mismatches/1,202 cases before native-host/error-input corrections. Earlier adapter logs are RED, not proof of success.
- `paths-process-filesystem-green.log` at `f876fd91`:5 tests plus the ignored subprocess helper invoked explicitly three times; all URL/real-filesystem/cloud boundaries above.
- `paths-retained-matrices.log` at `f876fd91`:15 tests across `paths`, `differential_paths`, `lossless_paths`, including96 native wrapper outcomes,5,832 Node POSIX helper outcomes and four existing raw-unit realpaths. Old standalone/historical-pin logs are not acceptance evidence.
- `paths-final-runtime.log` at `45e435e2`:16 tests GREEN plus the child helper invoked explicitly three times after fixture type/lint corrections; `paths-final-boundaries.log` at `e88cb5a2` revalidates the segment-update readability extraction. Earlier retained algorithm proofs intersecting this extraction are backed by the final adversarial path matrix; no redundant broad runtime rerun.
- `paths-workspace-summary.json` at `45e435e2`: required workspace/all-targets/keep-going check exits0, zero errors/warnings, successful build-finished. `paths-final-clippy-summary.json`: four-package warning-mode all-target/all-feature lint plus the two corrected fixture targets yield zero changed-primary findings. There are1,197 prior global diagnostics and four untouched `paths.rs` borrow findings, not a clean project lint baseline.
- Protected unmodified common-reference strict fixture compiler0 (`paths-oracle-types-green.log`), new oracle Biome0 (`paths-oracle-biome.log`). Initial two duplicate-property TS2783 diagnostics fixed with equivalent Object.assign, never suppressed. Manual changed-line Rust/TS readability audit is clean: segment updates extracted, native error paths explicit, no nesting beyond two levels in new production helpers. No metrics binary available. Fmt checked before each commit; inventory counts remain locked and final status is recorded in the ledger.
