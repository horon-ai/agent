//! `[rules]`: which rule collections beside horon-agent's own are read.
//!
//! horon-agent always reads its own rule directories (`~/.horon/rules`, the
//! workspace `.horon/rules`) and the shared `.agents/rules` convention. The
//! directory `omp` owns in the user's home is a separate decision: reading it
//! imports another agent's instructions into every session, so it has its own
//! switch and the switch is off by default. The source table in `rules` reads
//! this value before it opens the directory.

use serde::{Deserialize, Serialize};

/// Rule sources horon-agent does not own.
///
/// `[rules]` in config.toml. With the switch off, the directory is never opened.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RulesConfig {
    /// Read `~/.omp/agent/rules` and `~/.omp/agent/RULES.md`. Off by default.
    pub omp_user: bool,
}

#[cfg(test)]
#[path = "rules_tests.rs"]
mod tests;
