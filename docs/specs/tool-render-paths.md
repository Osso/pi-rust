# Tool-rendered paths

- Shortening and tilde path resolution use frozen Node `os.homedir()`, including HOME unset passwd lookup and explicit lookup failure; never substitute an empty home directory or panic around renderer catch. Path canonicalization alone retains its frozen explicit catch-and-return-original behavior.
- Display shortening leaves relative input paths and paths with an empty home unchanged. Resolve a nonempty relative home against the process cwd; when both home and input are absolute, shortening does not require cwd. Return `~` for the home itself and `~/` plus the normalized relative suffix for descendants. Paths outside home retain their original spelling, including dot segments. A sibling with a shared name prefix is not a descendant. Preserve raw UTF-16 units in the comparison and output.
- `shortenPath` exposes the shared native SystemError. Path linking/rendering propagate lookup and resolution diagnostics through PathError to existing renderer HandlerError callbacks; ToolExecutionComponent retains frozen catch behavior.
- Invalid/empty tool paths retain frozen invalid-argument/ellipsis behavior without a home lookup.
- [Home shortening contract and fixture coverage (relative-home correction pending gate)](../porting/traceability/paths.md#relative-home-correction-pending-gate).
- [Traceability and process-level differential proof](../porting/traceability/render-utils.md#q5-current-pin-homedir-boundary-2026-10-23).
