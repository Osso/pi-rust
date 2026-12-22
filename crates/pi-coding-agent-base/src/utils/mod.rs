pub mod abort;
pub mod ansi;
pub mod atomic_file;
pub mod chalk;
pub mod changelog;
pub mod child_process;
pub mod clipboard;
pub mod clipboard_image;
pub mod clipboard_native;
pub mod clipboard_temp_files;
pub mod deprecation;
pub mod elapsed_time;
pub mod executable;
pub mod exif_orientation;
pub mod footer_status;
pub mod frontmatter;
pub mod fs_watch;
pub mod git;
pub mod git_project;
pub mod html;
pub mod image_convert;
pub mod image_process;
pub mod image_resize;
pub mod image_resize_core;
pub mod iso_time;
pub mod json;
pub mod lockfile;
pub mod management_http;
pub mod mime;
pub mod open_browser;
pub mod paths;
pub mod photon;
pub mod pi_user_agent;
pub mod private_paths;
pub mod random;
pub mod secret_filter;
pub mod shell;
pub mod sleep;
pub mod syntax_highlight;
pub mod terminal_current_directory;
pub mod tools_manager;
pub mod uncaught;
pub mod version_check;
pub mod windows_self_update;

/// CLI flags accept only 1, true and yes, without trimming whitespace.
pub fn is_truthy_env_flag(value: Option<&str>) -> bool {
    value.is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("yes"))
}
