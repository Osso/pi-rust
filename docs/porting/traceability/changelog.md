# changelog traceability

Pinned source: `packages/coding-agent/src/utils/changelog.ts` at `258073c32c31095f6c887f64585f3820893aa130`.
Rust: `crates/pi-coding-agent-base/src/utils/changelog.rs`.

Differential proof: `oracle/changelog-oracle.ts` drives the pinned module's link normalization, parsing,
comparison, and `getNewEntries`; the Rust side repeats each case
(`crates/pi-coding-agent/tests/differential_changelog.rs`): 14 link fixtures × 2 version forms,
one parse fixture plus a missing file, 3 comparisons, and 4 `lastVersion` values. Focused test:
`parse_changelog_reads_sections_and_ignores_unversioned_headers`.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `changelog.ts:4-9` | Entry shape (`major`, `minor`, `patch`, `content`) | `ChangelogEntry` |
| `changelog.ts:11-16` | Repository base, legacy repo rewrite, absolute-URL scheme detection, inline link regex | `GITHUB_REPO`, `CHANGELOG_LINK_BASE_PATH`, `normalize_changelog_link_target`; 14 differential link cases |
| `changelog.ts:18-25` | Tag normalization (`v` prefix) | `normalize_tag`; exercised by every differential link case |
| `changelog.ts:27-43` | Split fragment/query/path | `split_local_target` |
| `changelog.ts:44-47` | Backslashes become forward slashes | `normalize_path_part` |
| `changelog.ts:48-60` | Resolve relative and root-absolute paths against `packages/coding-agent`; reject escapes | `resolve_repository_path`, `posix_normalize`; differential cases include `../../../../README.md` and `/packages/...` |
| `changelog.ts:61-68` | Trailing slash or extensionless basename means a directory (`tree` route) | `is_directory_target`; differential `docs/`, `docs`, `examples/extensions/` |
| `changelog.ts:70-103` | GitHub URL construction, legacy `pi-mono` rewrite, external URLs untouched, percent-encoding | `normalize_changelog_link_target`, `encode_uri`; differential Unicode (including supplementary characters), URI punctuation, literal percent escapes, spaces, query, and external cases |
| `changelog.ts:105-114` | Rewrite every inline Markdown link | `normalize_changelog_links`; differential 28 requests |
| Common pin `changelog.ts:122`, `readFileSync(..., "utf-8")` | Invalid UTF-8 becomes U+FFFD; valid sections survive | `changelog_replaces_invalid_utf8_without_dropping_sections`; RED `/tmp/utf8-changelog-red.log`, GREEN `/tmp/utf8-changelog-green.log` |
| `changelog.ts:116-176` | `## x.y.z` section parsing, unversioned headers reset, missing file → empty, read error warning; nullish defaults satisfy strict indexed-access typing | `parse_changelog`; no runtime delta; `suite_core_1 differential_changelog::` (4 tests) |
| `changelog.ts:178-185` | Lexicographic major/minor/patch comparison | `compare_versions`; differential 3 cases |
| `changelog.ts:187-199` | Entries newer than `lastVersion`; missing/invalid parts become zero | `get_new_entries(&JsString)`; differential `0.78.5`, `0.79.0`, `0.77`, `garbage`; `unpaired_surrogate_version_parts_count_as_zero` (unexecuted: coding lib does not compile) |
| `changelog.ts:201` | Re-export `getChangelogPath` | `pub use crate::config::get_changelog_path` |

## Re-pin delta: parse the leading seen version

VERIFIED (e731bb033 diff, commit `52d5e2afa`): `getNewEntries` trims `lastVersion`, captures an optional lowercase `v` plus the leading `major.minor.patch`, and ignores a prerelease/build suffix. It returns `undefined` when the three numeric components are absent. Rust returns `Option<Vec<ChangelogEntry>>`; the interactive caller records the current version and skips display when parsing returns `None`.

VERIFIED (behavioral proof): `suite_core_1 differential_changelog::` passes 4 tests, including `0.78.5-20261020.7`, `0.78.5+build.3`, `0.78.4-beta.1`, and an incomplete version. The interactive changelog test proves an invalid saved version is replaced without rendering. Numeric extremes beyond the existing repository parity bar remain an approved gap.

## Gaps

- `normalizeChangelogLinks` accepts `string | ChangelogEntry` in TypeScript. Rust models the union
  with `normalize_changelog_links(markdown, version)` and
  `normalize_changelog_links_for_entry(markdown, version)`; both funnel into the same implementation.
  This is the typed-input exclusion: a Rust caller cannot pass a non-string/non-entry value.

## Discrepancies

- DRIFT (RED-first after the coding lib compiles): `getNewEntries` uses `Number(part)`; Rust
  parses `u64`, so whitespace (`" 2"`), exponent (`"1e1"`), hex (`"0x2"`), negative and
  fractional parts diverge from `changelog.ts:189-195`.

## Proof inventory

- Differential: 28 link requests + 1 parse + 3 comparisons + 4 new-entry queries.
- Focused cases: 1 (multi-section parse, unversioned reset, missing file via differential).
- Bug-hunt fix (w29): read failures print `Warning: Could not parse changelog: Error: <Node readFileSync message>`; test `unreadable_changelog_warns_with_the_node_read_error`.
- Bug-hunt fix (w29): directory detection uses Node `path.posix.basename` (ignores trailing separators); link case `[Examples](docs\\v1.0\\)` in the differential.

- gap (pathological input, w74-split-sweep 4-6): interior U+FEFF in a version heading, link destination, or trailing line is not treated as JS whitespace.
