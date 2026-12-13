// Process-local integration fixtures; process-sensitive fixtures keep standalone targets.

#[path = "agent_core_applied_edits_result.rs"]
pub mod agent_core_applied_edits_result;
#[path = "agent_core_edit_diff_full.rs"]
pub mod agent_core_edit_diff_full;
#[path = "agent_core_edit_line_endings.rs"]
pub mod agent_core_edit_line_endings;
#[path = "agent_core_edit_record.rs"]
pub mod agent_core_edit_record;
#[path = "agent_core_lossless_edit.rs"]
pub mod agent_core_lossless_edit;
#[path = "coding_agent_truncate.rs"]
pub mod coding_agent_truncate;
#[path = "custom_editor.rs"]
pub mod custom_editor;
#[path = "edit_diff.rs"]
pub mod edit_diff;
#[path = "edit_input_boundaries.rs"]
pub mod edit_input_boundaries;
#[path = "edit_tool_preview.rs"]
pub mod edit_tool_preview;
#[path = "edit_write_tools.rs"]
pub mod edit_write_tools;
#[path = "format_size.rs"]
pub mod format_size;
#[path = "truncation_constants.rs"]
pub mod truncation_constants;

#[path = "support/render_theme.rs"]
mod render_theme;
#[path = "support/extensions.rs"]
pub mod shared_extensions;
#[path = "support/render_owner.rs"]
pub mod shared_render_owner;
#[path = "../../pi-tui/tests/support/virtual_terminal.rs"]
pub mod shared_tui_virtual_terminal;

#[path = "extension_examples_editors.rs"]
pub mod extension_examples_editors;
