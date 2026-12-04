# Tool-rendered paths

- Shortening and tilde path resolution use frozen Node `os.homedir()`, including HOME unset passwd lookup and explicit lookup failure; never substitute an empty home directory or panic around renderer catch. Path canonicalization alone retains its frozen explicit catch-and-return-original behavior.
- Input normalization looks up `os.homedir()` when tilde expansion is enabled and no explicit home is supplied, even for input without a tilde. An explicit empty home is used as supplied: bare `~` becomes empty and `~/child` becomes `child`.
- `shortenHomePath` leaves relative input paths and paths with an explicitly empty home unchanged. Resolve a nonempty relative home against the process cwd; when both home and input are absolute, shortening does not require cwd. Return `~` for the home itself and `~/` plus the normalized relative suffix for descendants. Paths outside home retain their original spelling, including dot segments. A sibling with a shared name prefix is not a descendant. Preserve raw UTF-16 units in the comparison and output.
- Loaded-resource `formatDisplayPath` returns relative input before any home lookup. For absolute input, an empty home resolves against cwd; unlike `shortenHomePath`, it also leaves a relative suffix beginning with `..` unchanged, including `..name`.
- `getCwdRelativePath` resolves cwd before the file path; `formatPathRelativeToCwdOrAbsolute` resolves the file with the supplied cwd first. Preserve the resulting error precedence.
- `shortenPath` exposes the shared native SystemError. Path linking/rendering propagate lookup and resolution diagnostics through PathError to existing renderer HandlerError callbacks; ToolExecutionComponent retains frozen catch behavior.
- Invalid/empty tool paths retain frozen invalid-argument/ellipsis behavior without a home lookup.
- [Home shortening contract and fixture coverage](../porting/traceability/paths.md#relative-home-correction).
- [Traceability and process-level differential proof](../porting/traceability/render-utils.md#q5-current-pin-homedir-boundary-2026-10-23).
