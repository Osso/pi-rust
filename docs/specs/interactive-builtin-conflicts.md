# Interactive builtin command conflicts

Frozen `interactive-mode.ts:772–785,2020–2026` at the [common pin](../porting/source-lock.json) defines conflict warnings.

- Match resolved commands against builtin names exactly, preserving registration order.
- An unchanged invocation says `Skipping in autocomplete.`; an alias says `Available as '/<invocationName>'.`.
- Warning paths retain each command's source-info path, including arbitrary UTF-16.
- Loaded-resource extension diagnostics append builtin conflicts after command diagnostics and before shortcut diagnostics.
- Mixed diagnostic sections render Skill conflicts, Prompt conflicts, Extension issues, then Theme conflicts. Preserve that evaluation order and omit empty sections.

No native test yet checks the builtin conflict warning matrix: nonbuiltin, unchanged invocation,
aliased duplicates with a lone-surrogate source path, and mixed/case-sensitive names in the public
resolved-command data.

No native test yet checks the complete mixed four-section frame, including a low-surrogate theme
warning.

[Branch/proof map](../porting/traceability/interactive-mode.md#builtin-conflict-warnings).
