# changelog traceability

Pinned source: `packages/coding-agent/src/utils/changelog.ts` at the [common pin](../source-lock.json).
Rust: `crates/pi-coding-agent-base/src/utils/changelog.rs`.

Differential proof: `oracle/changelog-oracle.ts` drives the pinned module's link normalization, parsing,
comparison, and `getNewEntries`; the Rust side repeats each case
(`crates/pi-coding-agent/tests/differential_changelog.rs`): 16 link fixtures × 2 version strings (`0.79.0`, `v1.2.3`),
one ordinary parse fixture, one BOM/malformed UTF-8 parse fixture, a missing file, 3 comparisons, 8 `lastVersion` values, and packaged release parsing
and link normalization for each release's own version. Focused test:
`parse_changelog_reads_sections_and_ignores_unversioned_headers`.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `ChangelogEntry` | Entry shape (`major`, `minor`, `patch`, `content`) | `ChangelogEntry` |
| Module constants and regexes | Repository base, legacy repo rewrite, absolute-URL scheme detection, inline link regex | `GITHUB_REPO_URL`, `CHANGELOG_LINK_BASE_PATH`, `normalize_changelog_link_target`, `JS_SPACE`; 16 differential link fixtures |
| `entryVersion`, `normalizeTag` | Tag normalization (`v` prefix) | `normalize_tag`; exercised by every differential link case |
| `splitLocalTarget` | Split fragment/query/path | `split_local_target` |
| `normalizePathPart` | Backslashes become forward slashes | `normalize_path_part` |
| `resolveRepositoryPath` | Resolve relative and root-absolute paths against `packages/coding-agent`; reject escapes | `resolve_repository_path`, `posix_normalize`; differential cases include `../../../../README.md` and `/packages/...` |
| `isDirectoryTarget` | Trailing slash or extensionless basename means a directory (`tree` route) | `is_directory_target`; differential `docs/`, `docs`, `examples/extensions/` |
| `normalizeChangelogLinkTarget` | GitHub URL construction, legacy `pi-mono` rewrite, first matching `/packages/agent` segment rewrite on canonical `blob`/`tree` URLs (followed by `/` or end of target), external URLs untouched, percent-encoding | `normalize_changelog_link_target`, `rewrite_legacy_repo`, `rewrite_agent_package_path`, `pin_floating_ref`, `is_external_target`, `pin_local_target`, `encode_uri`; differential Unicode (including supplementary characters), URI punctuation, literal percent escapes, spaces, query, external cases, and repeated legacy path segments (RED below) |
| `normalizeChangelogLinks` | Rewrite every inline Markdown link; use ECMAScript whitespace for both the destination boundary and optional title separator | `normalize_changelog_links`, `normalize_changelog_links_for_entry`; shared `JS_SPACE` class; differential matrix: 32 link requests plus each packaged release |
| `parseChangelog`, `readFileSync(..., "utf-8")` | Retain the leading BOM; malformed UTF-8 becomes U+FFFD; valid sections survive | `read_changelog_file` returns bytes; `parse_changelog` uses `String::from_utf8_lossy(&bytes)`, borrowing valid UTF-8 and allocating decoded text only for malformed bytes. `changelog_replaces_invalid_utf8_without_dropping_sections` now compares the same file in both runtimes: BOM before the first heading, truncated `E2 82` and invalid `FF` within the next release, and an intact final release. VERIFIED: both parsers returned the same two entries (`target/verify-file-text-osc.log`). |
| `parseChangelog` | `## ` starts a section, including unversioned headers; version matching within the heading uses ASCII digits and JS whitespace, section trim uses JS whitespace, interior CRLF is preserved; missing file → empty, read error warning | `parse_changelog` and `parse_section`; one borrowed slice per section rather than cloned lines; heading/trim regression RED below |
| `compareVersions` | Lexicographic major/minor/patch comparison | `compare_versions`; differential 3 cases |
| `getNewEntries` | Entries newer than the leading `major.minor.patch`; missing/invalid numeric prefix returns `undefined` | `get_new_entries(&JsString)`; 8 differential values (including `0.78.5`, `0.79.0`, `0.77`, `garbage` and the re-pin cases below); `unpaired_suffix_does_not_change_the_leading_version` |
| `getChangelogPath` re-export | Re-export `getChangelogPath` | `pub use crate::config::get_changelog_path` |

## Re-pin delta: parse the leading seen version

VERIFIED (e731bb033 diff, commit `52d5e2afa`): `getNewEntries` trims `lastVersion`, captures an optional lowercase `v` plus the leading `major.minor.patch`, and ignores a prerelease/build suffix. It returns `undefined` when the three numeric components are absent. Rust returns `Option<Vec<ChangelogEntry>>`; the interactive caller records the current version and skips display when parsing returns `None`.

VERIFIED (behavioral proof): `suite_core_1 differential_changelog::` passes 4 tests, including `0.78.5-20261020.7`, `0.78.5+build.3`, `0.78.4-beta.1`, and an incomplete version. The interactive changelog test proves an invalid saved version is replaced without rendering. Numeric extremes beyond the existing repository parity bar remain an approved gap.

## Interactive startup consumer

VERIFIED (static Rust audit): `InteractiveMode::get_changelog_for_display` checks `session().agent().message_count() != 0` before reading the saved changelog version or resolving the changelog path. The count reads the transcript length under the agent state lock; this check does not clone the transcript. The empty-history startup path retains the existing version selection, display, saved-version update and install-telemetry behavior. A resumed session with nonempty history still skips this path.

## Gaps

- `normalizeChangelogLinks` accepts `string | ChangelogEntry` in TypeScript. Rust models the union
  with `normalize_changelog_links(markdown, version)` and
  `normalize_changelog_links_for_entry(markdown, version)`; both funnel into the same implementation.
  This is the typed-input exclusion: a Rust caller cannot pass a non-string/non-entry value.

## Discrepancies

- SUPERSEDED: the former split-part `getNewEntries` drift note (whitespace, exponent, hex, negative and fractional parts) and missing/invalid-parts-as-zero trace describe the old contract, not the leading-version regex documented above.
- First matching path-segment rewrite: VERIFIED pre-fix RED (`target/changelog-first-match-red.log`), link fixture index 4 at `0.79.0`. For the legacy repository URL containing `packages/agent-tools/packages/agent/test/packages/agent/README.md?raw=1#L2`, pinned TypeScript leaves the second `packages/agent` unchanged; pre-fix Rust rewrites both to `packages/agent-core`. The current Rust implementation selects only the first matching segment, skipping `agent-tools`. VERIFIED: At `35943d1c2`, all 30 link outputs matched the pinned TypeScript. Five focused tests passed, including the non-root read-error check; strict all-features library Clippy passed for `pi-coding-agent-base`. See `target/verify-changelog-first-match.log`.

- Heading parsing and section trim: VERIFIED pre-fix RED (`target/changelog-heading-red.log`), `changelog_keeps_crlf_but_uses_javascript_version_digits_and_trimming`. Pre-fix Rust retained trailing U+FEFF, accepted Arabic-Indic version digits as a zero version, and missed the later version match in a heading with U+FEFF whitespace. The expected entries preserve internal CRLF and trailing U+0085, which JS does not trim. The current implementation takes one slice per section, searches only its heading using ASCII digits and JS whitespace, and applies JS trim before copying the section content. VERIFIED: Pinned TypeScript and Rust return the same two releases for this fixture (`target/frozen-changelog-heading.log`).

- Inline link whitespace: VERIFIED pre-fix RED (`target/changelog-link-space-red.log`), link fixture index 13 at `0.79.0`. Pinned TypeScript treats U+FEFF as the title separator and preserves the title; pre-fix Rust percent-encodes U+FEFF and the opening quote as part of the destination. Pinned TypeScript does not treat U+0085 as a URL separator and encodes it as `%C2%85` in the `blob` URL; pre-fix Rust treats it as whitespace and produces a `tree` URL. The current inline link regex uses the shared ECMAScript `JS_SPACE` class for both boundaries, closing the former U+FEFF gap.

## Proof inventory

- Historical differential matrix: 16 link fixtures × 2 version strings = 32 link requests + 1 parse + 1 missing-file parse + 3 comparisons + 8 new-entry queries. The BOM/malformed-byte comparison is additional. VERIFIED at `106c1bb06`: all 32 short link outputs and all 255 packaged releases’ complete normalized Markdown matched pinned TypeScript. The packaged comparison uses each release’s own version. All 7 focused tests and strict all-features library Clippy passed (`target/verify-changelog-link-whitespace.log`).
- VERIFIED at `ea4ab7d3a`: the packaged `CHANGELOG.md` (771,742 bytes) produced the same 255 entries in order, with identical versions and complete content, under Rust and pinned TypeScript. All 7 changelog tests, 3 interactive consumer tests, and strict all-features library Clippy passed (`target/verify-changelog-sections.log`).
- Bug-hunt fix (w29): read failures print `Warning: Could not parse changelog: Error: <Node readFileSync message>`; test `unreadable_changelog_warns_with_the_node_read_error`.
- Bug-hunt fix (w29): directory detection uses Node `path.posix.basename` (ignores trailing separators); link case `[Examples](docs\\v1.0\\)` in the differential.
