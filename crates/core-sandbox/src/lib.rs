//! Cross-platform process isolation: path policy, OS wrappers, and process-tree reaping.
mod policy;
mod run;
mod tree;
mod wrap;

pub use policy::{SandboxError, SandboxPolicy};
pub use run::{SandboxOutput, SandboxedChild, SandboxedCommand};
pub use wrap::{Backend, bwrap_args, seatbelt_profile};
