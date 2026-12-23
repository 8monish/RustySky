//! Shared request and session lifecycles.
pub(super) mod bounded;
pub(super) mod interactive;
mod scripted;
pub(super) use scripted::failover::Alternative;
pub mod usage;
