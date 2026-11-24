//! Isolated stateless Supervisor instruction-evaluator tests.
//!
//! The provider registry is process-global, so this module stays in its own test target.

use crate::shared_oracle as oracle;

#[path = "differential_supervisor_instruction_evaluator.rs"]
mod differential_supervisor_instruction_evaluator;

#[path = "support/oracle.rs"]
pub mod shared_oracle;
