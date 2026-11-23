# Ordinary-object prototype lookup gaps

[Policy](../../specs/object-prototype-lookups.md): approved runtime-oddity exclusion, 2026-10-23. Retired `pi-js-compat::object_prototype` and its exclusive tests. No frozen TS module corresponds to that former runtime-emulation table.

| Frozen boundary | Native behavior | Status/proof |
|---|---|---|
| interactive-mode.ts:391–403 display-name inherited truthiness | Explicit display-map keys, then built-in/OAuth exclusions | gap; own_key_tables native regression |
| interactive-mode.ts:6879–6898 inherited default interpolation | Explicit provider defaults only | gap; ordinary completion frame/error proofs retained |
| theme.ts:1156–1221 inherited extension value | Unknown extension returns None, renders unhighlighted | gap; own_key_tables regression; named-language/grammar proofs retained |

Historical inherited-value matrices are retired, not current parity evidence. The idle-compaction inherited-TTL gap was specific to source pin `4f9e6f8a4`; locked source `258073c32` replaced that table with explicit conditions and a 5-minute default, so it is no longer a current gap. Existing callback error carriers and outer render catch behavior remain unchanged; only the emulated prototype-generated failures are removed.
