#[path = "differential_settings_manager/mod.rs"]
mod settings_manager_oracle;

#[test]
fn settings_manager_matches_the_pinned_typescript_source() {
    settings_manager_oracle::run();
}

#[test]
fn settings_manager_bidirectional_stale_writers_preserve_unknown_fields() {
    settings_manager_oracle::bidirectional();
}

#[test]
fn settings_manager_preserves_queued_save_ordering() {
    settings_manager_oracle::queued_write_ordering();
}

#[test]
fn compaction_threshold_helper_matches_frozen_typescript() {
    settings_manager_oracle::threshold_helper();
}

#[test]
fn settings_manager_reports_removed_threshold_after_reload_and_project_trust() {
    settings_manager_oracle::removed_threshold_reload_and_trust();
}

#[test]
fn settings_manager_orders_initial_load_errors_by_scope_like_frozen() {
    settings_manager_oracle::initial_load_error_order();
}
