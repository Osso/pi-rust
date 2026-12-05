//! Frozen NodeExecutionEnv resolves `~` literally; HOME does not expand filesystem paths.

use pi_agent_core::harness::env::{NodeExecutionEnv, NodeExecutionEnvOptions};
use pi_agent_core::harness::types::FileSystem;
use pi_js_compat::js_json::JsString;
use pi_js_compat::process_env;

#[tokio::test]
async fn home_path_remains_literal_under_process_env_overlay() {
    process_env::set("HOME", "/overlay/home");
    let filesystem = NodeExecutionEnv::new(NodeExecutionEnvOptions {
        cwd: "/work".into(),
        ..Default::default()
    });
    let resolved = filesystem
        .absolute_path(&JsString::from("~/session.jsonl"), None)
        .await
        .expect("absolute path");
    process_env::remove("HOME");

    // Frozen harness/env/nodejs.ts:47–49,257–258 only applies node:path.resolve.
    // frozen_home_path_resolution_is_literal_for_each_home_value proves both HOME variants.
    assert_eq!(resolved, "/work/~/session.jsonl");
}
