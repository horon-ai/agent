//! Code search for the `agentgrep` tool: exact search, ranked file discovery,
//! outlines and traces over one workspace.
//!
//! Started from agentgrep 0.1.7 (<https://github.com/1jehuang/agentgrep>, MIT).
//! The search itself is this crate's own: it runs inside the process, shares the
//! files out over the threads there are and needs no `rg`.

pub mod args;
mod context;
pub mod find;
mod names;
pub mod outline;
pub mod render;
pub mod search;
pub mod smart_dsl;
pub mod smart_engine;
mod structure;
mod workspace;

#[cfg(all(test, target_os = "linux"))]
mod linux_tests;
