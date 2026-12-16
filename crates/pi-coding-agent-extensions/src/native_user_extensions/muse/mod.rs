//! Native Muse Code subscription transport.
mod mcp;
#[cfg(test)]
mod tests;
use serde_json::{Value, json};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
