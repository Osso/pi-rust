# Configuration path errors

- Package/README and default XDG/home path failures remain catchable at the same boundaries as frozen config.ts.
- Error carriers retain the originating native error, including constructor identity, code, SystemError info, errno/syscall and URL input properties. Message projection does not replace the source object.
- PathError→ConfigError preserves the native source. File-URL validation retains TypeError/URIError and Node error codes.
- Preserve source lookup ordering and source catches. No alternate getter, panic-based compatibility path, or catch_unwind around path resolution.
- [Traceability](../porting/traceability/config.md) distinguishes the carrier prerequisite from the getter/consumer Result cascade.

## File tool errors

- [x] For `EPERM` with `/run/config-guard/enforcing` present, append: `Access was denied by config-guard policy (the approval prompt was declined or timed out). Do not retry or work around it; ask the user to allow access.` With no marker or a different errno, preserve the existing message (`write_reports_config_guard_only_for_eperm_with_marker`).

## Metadata and derived paths

- Package name, version, app name/title and config-directory name preserve exact UTF-16 from native JSON parsing, including unmatched units. Package file bytes use Node UTF-8 decoding; syntax errors retain their lossless messages.
- Original configuration text/path getters retain UTF-16 and use Node path joining. Encode only when crossing filesystem, process or terminal interfaces; do not add alternate scalar getters.
- Environment names remain native strings. Derive them with JavaScript uppercasing and encode at the environment boundary; human help labels derive separately from raw metadata and pad before terminal encoding.
- HTTP metadata headers use the shared WebIDL ByteString boundary, not UTF-8 replacement. See [lossless content](lossless-content.md).
- Pi's build-controlled manifest follows the typed PackageJson contract. Wrongly-typed known fields are excluded inputs and fail explicitly at load/module evaluation through the shared uncaught authority; never default them silently. Omitted fields and valid empty strings retain frozen defaults (decision 2026-10-23).

## Install paths

- Absolute comparison paths do not consult cwd. Relative paths retain Node's cwd failures; use Node dirname for a relative single-component package's writable parent.
- POSIX entrypoint walking treats backslashes as filename characters. The separate inferred-npm branch deliberately selects win32 parsing when the package path contains a backslash, even on POSIX; preserve drive-relative roots, UNC share roots and original separators.

## Spawn probes

- Validate configured package-manager file/argv strings before native encoding and exec. Node's synchronous argument rejections remain native coded TypeErrors, not wrapped probe failures; actual failed exec/status results retain frozen requireSuccess handling.
