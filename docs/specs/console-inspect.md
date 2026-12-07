# SDK console argument inspection

SDK examples use the shared Node IO/argument inspection authority in `pi-js-compat/src/node_fs.rs`, not JSON rendering. [SDK proof](../porting/traceability/sdk-examples.md).

## What it must do

- [x] Preserve Node's non-colored inspection of SDK string arrays and diagnostic objects: quoting, spacing, compact rows, multiline indentation, depth and truncation.
- [x] Split long strings after each newline into quoted segments joined by ` +` line breaks (Node `formatPrimitive`, breakLength 80).
- [x] Preserve UTF-16 string units until inspection escapes or the final UTF-8 output boundary.
- [x] Keep existing filesystem/spawn error inspection on the same formatting authority.
- [x] The SDK skills example prints skill arrays and diagnostic warning objects through this inspection.
- [x] Color console arguments like Node's console: `shouldColorize(process.stdout)` (`FORCE_COLOR` decides alone; otherwise a TTY with `getColorDepth() > 2`) selects the default `inspect.styles` (string green, number/boolean yellow, null bold, undefined grey, `[Array]`/`[Object]` cyan, quoted keys green). Layout widths ignore color codes like `removeColors`.

## How it works

- [Shared Node IO mapping](../porting/traceability/node-fs-errors.md).

## Implementation inventory

- `crates/pi-js-compat/src/node_fs.rs`: shared quoting/container/column layout and `stylize`.
- `crates/pi-js-compat/src/node_tty.rs`: `getColorDepth` and the console color decision.
- `crates/pi-coding-agent/examples/sdk/02_custom_model.rs`: available-model console list.
- `crates/pi-coding-agent/examples/sdk/04_skills.rs`: skill list and diagnostic objects.

## Tests asserting this spec

- `crates/pi-js-compat/tests/console_inspect.rs`: `console_log_colors_respect_environment_and_stdout_terminal_status` checks automatic color selection for a pipe and a pty.
- `crates/pi-coding-agent/tests/example_sdk_custom_model.rs`
- `crates/pi-coding-agent/tests/example_sdk_skills.rs::sdk04_skill_and_diagnostic_console_values_have_node_formatting`: SDK04 skill-array and warning-object output, plain and colored.

## Known gaps (current cycle)

- [x] Fourteen default-inspection cases plus13 IO regression cases pass at3129cc56; SDK02 full-output/error cases pass. SDK04 warning-object integration remains pending.
- [x] TTY automatic-color behavior is ported and asserted with literal expected output on a pipe and a pty.
- Recorded gaps: the win32 `getColorDepth` branch; Node's one-time `process.emitWarning` when `FORCE_COLOR` overrides `NO_COLOR`/`NODE_DISABLE_COLORS`; inherited `Object.prototype` names as `TERM`.

## Out of scope

JavaScript functions, symbols and cyclic/non-JSON argument objects are outside this typed helper's input domain. `console.warn`/`console.error` colors (stderr TTY) are not used by the SDK examples' inspected values.
