//! Bundled native extensions, layered above the coding-agent core.

pub mod bundled_extensions;
pub mod native_user_extensions;
#[path = "native_user_extensions/tps/mod.rs"]
pub mod tps;

#[cfg(test)]
#[path = "../../pi-coding-agent/tests/support/executable_script.rs"]
pub(crate) mod executable_script;
pub use pi_coding_agent_core::{config, core, internal_runner, modes, supervisor, utils};
