#![recursion_limit = "512"]

// Process-local integration fixtures; process-sensitive fixtures keep standalone targets.

#[path = "config_error_sources.rs"]
pub mod config_error_sources;
#[path = "errno_codes.rs"]
pub mod errno_codes;
#[path = "event_bus.rs"]
pub mod event_bus;
#[path = "exec.rs"]
pub mod exec;
#[path = "executable_script_race.rs"]
pub mod executable_script_race;
#[path = "exif_orientation.rs"]
pub mod exif_orientation;
#[path = "fallible_notifications.rs"]
pub mod fallible_notifications;
#[path = "image_pipeline.rs"]
pub mod image_pipeline;
#[path = "keybindings_utf8.rs"]
pub mod keybindings_utf8;
#[path = "migrations_command_rename_errors.rs"]
pub mod migrations_command_rename_errors;
#[path = "supervisor_response.rs"]
pub mod supervisor_response;
#[path = "supervisor_service.rs"]
pub mod supervisor_service;

#[path = "question_custom_rejections.rs"]
pub mod question_custom_rejections;

// Shared support is compiled once per integration target.
#[path = "support/render_theme.rs"]
mod render_theme;
#[path = "support/bundled.rs"]
pub mod shared_bundled;
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
#[path = "support/extensions.rs"]
pub mod shared_extensions;
#[path = "support/image_fixtures.rs"]
pub mod shared_image_fixtures;
#[path = "support/tool_context.rs"]
pub mod shared_tool_context;
