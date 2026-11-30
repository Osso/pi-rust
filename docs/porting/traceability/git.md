# coding-agent git traceability

Pinned source: `packages/coding-agent/src/utils/git.ts` at `258073c32c31095f6c887f64585f3820893aa130`.

Differential proof: request `26008` executes the real pinned module across 55 URL, shorthand, ref, host, percent-encoding, and unsafe-path cases. Focused tests: `crates/pi-coding-agent/tests/git.rs`.

| TypeScript source | Observable contract | Rust mapping and proof |
|---|---|---|
| `git.ts:6-19` | `GitSource` exposes `type`, `repo`, `host`, `path`, optional `ref`, `pinned` | `utils::git::GitSource`/`GitSourceType` with camel-case wire names and omitted `ref` when absent; focused serialization test |
| `git.ts:21-74` | `splitRef` handles scp-like, protocol, and host/path forms; empty path or ref keeps the original URL | `split_ref`; focused ref/hash cases, differential `26008` |
| `git.ts:76-102` | Unsafe install parts reject malformed percent escapes, NUL, backslash, absolute paths, and `..` segments | `has_unsafe_git_install_part` and `decode_uri_component`; focused unsafe-path test |
| `git.ts:104-124` | Normalize `.git`, require host and at least two path segments, reject leading slash | `build_git_source`; focused incomplete-repository test |
| `git.ts:126-163` | Generic parser accepts scp-like and explicit protocols, requires a dotted host or `localhost` for shorthand | `parse_generic_git_url`; focused cases |
| `git.ts:172-180` | Without shorthand `git:` prefix only explicit `http(s)`, `ssh`, `git` URLs are accepted; normalize URL scheme letters to lowercase | `has_explicit_protocol`, `lowercase_url_scheme`; focused uppercase-scheme test |
| `git.ts:181-225` | Hosted parsing tries ref-qualified candidates, then https-prefixed candidates, then generic parsing | `hosted_git_info` + `parse_git_url`; differential `26008` |

Hosted parsing ports the pinned `hosted-git-info@9.0.3` subset: GitHub, Bitbucket, GitLab, Gist, SourceHut, shortcut protocols, `www.` stripping, extraction rules, and `decodeURIComponent` failure handling.

## Discrepancies

- The earlier pin rewrote `git://` as an invalid https-prefixed URL. The 258073c32 source fixes this; Rust now accepts `git://` as a protocol and preserves its normalized repository URL.
- Source quirk preserved: `https://github.com/user/repo@main#x` yields `ref = "x#main"` and `repo` ending in `#x`. Focused `preserves_hash_and_ref_interaction_from_source`.
- Gist single-segment URLs produce `path = "null/abc123"` because the source interpolates a `null` user; preserved and covered by differential cases.
- `url` crate parsing replaces the JavaScript WHATWG parser; differential cases cover protocols, credentials, ports, case, and percent-encoding.

## Proof inventory

- Focused cases: 9.
- Differential request: `26008`, 55 cases.

## Re-pin delta: protocol URL normalization

The 258073c32 source distinguishes the `git:` shorthand from `git://`, then normalizes URL scheme case before parsing. Rust now preserves lowercase git-protocol URLs and normalizes uppercase schemes such as `HTTPS://`. Behavioral tests cover GitHub and generic-host `git://` URLs plus an uppercase HTTPS URL. `suite_core_3 git::` passes 9 tests and common-pin differential `26008` passes. Targeted clippy passes for `pi-coding-agent-base` and `pi-coding-agent`.

## Q18 native git sources (2026-10-22)

`parse_git_url`, GitSource repo/host/path/reference, pre-URL splitting and unsafe
path validation retain native UTF-16 units. WHATWG URL/hosted URL parsing applies
Node encoding only at the URL parse boundary; original repo and non-URL refs remain
native. Percent validation decodes only percent byte runs and preserves unmatched
non-percent units; invalid percent/UTF-8 runs reject the source explicitly.
`lossless_git_source` covers an unpaired generic-git ref and compares the whole
result to frozen utils/git.ts through the existing oracle. Written but unexecuted
because the coding library is blocked. replacement-git-1:1728 total primaries,
zero utils/git.rs primary diagnostics. No runtime PASS claimed.
- Bug-hunt fix (w29): gist extractor treats empty segments as absent (hosted-git-info truthiness); differential source `https://gist.github.com/<id>/`.
