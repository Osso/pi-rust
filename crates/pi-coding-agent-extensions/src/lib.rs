//! Bundled native extensions, layered above the coding-agent core.

const TASKS_ORIGIN: &str = "https://tasks.localdomain";
const TASKS_CA: &str = "/etc/ssl/osso/nas-ca.pem";

pub mod bundled_extensions;
pub mod native_user_extensions;
#[path = "native_user_extensions/tps/mod.rs"]
pub mod tps;

#[cfg(test)]
#[path = "../../pi-coding-agent/tests/support/executable_script.rs"]
pub(crate) mod executable_script;

#[cfg(test)]
fn fixture_package() -> std::path::PathBuf {
    // A shared Cargo target can reuse a test binary compiled in a different checkout.
    std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo test manifest directory"))
        .join("../pi-coding-agent")
}

pub use pi_coding_agent_core::{config, core, internal_runner, modes, supervisor, utils};
