# grep-glob.ts — 258073c32 → e731bb033 traceability

Frozen source range: `packages/coding-agent/src/core/tools/grep-glob.ts`, `258073c32..e731bb033`. Rust: `crates/pi-coding-agent-tools/src/core/tools/grep_glob.rs`. Caller: [grep trace](grep.md).

| Exported symbol or branch | Rust mapping | Behavioral proof |
|---|---|---|
| `grepGlobArgs` | `grep_glob_args` | Real-rg glob cases in `suite_tools::differential_grep_tool`; argv assertions in `grep_rg` |
| `hasDirectoryPart` | `has_directory_part` | Top-level versus directory-qualified include/exclude cases |
| `withoutDotSlash` | `without_dot_slash` | `./` include and exclusion cases against the pinned source |
| `lastTopLevelSlash` | `last_top_level_slash`; skips escaped units and slash characters inside braces | Brace patterns with directory prefixes in the differential cases |
| `matchesGrepGlob` | `matches_grep_glob`; minimatch with `dot: true` and `nocomment: true`; applies only to directory-qualified globs | VERIFIED: `suite_tools::differential_grep_tool::coding_agent_grep_tool_matches_the_pinned_typescript_source` passes 1/1, including the frozen regression cases `#notes/*.ts` and `./#notes/*.ts`; root-relative paths, braces, `**`, and exclusions remain covered |

VERIFIED: positive filename-only globs use ripgrep's `--type-add`/`--type` path so they do not override ignore rules; filename-only exclusions use `--glob`; directory searches apply directory-qualified patterns against the search root after ripgrep emits an event. For explicit file exclusions, see the [grep trace](grep.md#explicit-file-filter-delta-4e9a89085-ca9ba92c4). INFERRED: a multi-file glob produced the same matching paths in different orders across separate oracle/native runs, so the Rust differential compares sorted paths like the changed TS regression. Rust keeps ripgrep event order; it does not sort results. This is an external scheduling gap, not a Rust sorting deviation. No new dependency.
