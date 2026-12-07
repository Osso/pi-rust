#[test]
#[ignore = "invoked explicitly by cloud-sync process differential"]
fn cloud_sync_process_child() {
    let input = pi_js_compat::js_json::parse_lossless(std::env::var("PATHS_INPUT").unwrap()).unwrap();
    pi_coding_agent::utils::paths::mark_path_ignored_by_cloud_sync(input.as_string().unwrap()).unwrap();
}

// Shared support is compiled once per integration target.
#[path = "support/executable_script.rs"]
pub mod shared_executable_script;
