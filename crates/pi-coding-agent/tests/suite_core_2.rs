#![recursion_limit = "512"]

// Process-local integration fixtures; process-sensitive fixtures keep standalone targets.

#[path = "differential_config_error_sources.rs"]
pub mod differential_config_error_sources;
#[path = "differential_image_pipeline.rs"]
pub mod differential_image_pipeline;
#[path = "differential_keybindings.rs"]
pub mod differential_keybindings;
#[path = "differential_migrations.rs"]
pub mod differential_migrations;
#[path = "differential_supervisor_response.rs"]
pub mod differential_supervisor_response;
#[path = "differential_supervisor_service.rs"]
pub mod differential_supervisor_service;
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

#[path = "question_custom_rejections.rs"]
pub mod question_custom_rejections;

// Shared support is compiled once per integration target.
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
