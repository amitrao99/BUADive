//! Platform-independent heart of Deskhand: shared types, the policy that decides
//! what may happen, redaction, and the agent loop. No I/O and no unsafe code.

pub mod agent;
pub mod policy;
pub mod redact;
pub mod sanitize;
pub mod types;

pub use types::*;
