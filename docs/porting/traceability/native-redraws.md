# Native redraws extension

Source: `/syncthing/Sync/Projects/archive/pi/.pi/extensions/redraws.ts`. Native entry: `pi_coding_agent_extensions::native_user_extensions::redraws::factory()`.

| Source behavior | Rust behavior and proof |
| --- | --- |
| Register `/tui` with `Show TUI stats`; ignore arguments. Without UI, return without notification. | `redraws_command_is_silent_before_ui_binding` invokes the registered handler before UI binding. |
| Read `tui.fullRedraws` inside `ui.custom`, call `done` before mounting the empty component, then notify at `info` level. | The UI-thread factory reads `TuiRenderer::full_redraws()` for the current mode. It returns the formatted notice through `done`. `redraws_command_reports_live_renderer_after_resize` submits `/tui` through the editor twice and checks terminal output against the renderer before and after a width change. |

The renderer owns the counter. The extension does not count requests, reset the counter, or keep a session cache. A UI that does not run custom components has no renderer sample and displays no statistic; it does not substitute zero.
