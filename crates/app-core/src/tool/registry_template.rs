//! Reusable read-mostly [`Registry`] template shared across independent sessions.

use super::{LazyActivation, McpPolicyIndex, Registry, Tool, session_mcp};
use crate::compaction::CompactionManager;
use crate::skill::SkillRegistry;
use std::collections::HashMap;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, RwLock as StdRwLock, Weak};
use tokio::sync::RwLock;

/// Non-owning handle used by tools stored inside a registry.
///
/// A tool cannot strongly own the registry containing it without creating an
/// Arc cycle. Upgrade this handle only for the duration of a tool call.
pub(super) struct WeakRegistry {
    pub(super) tools: Weak<RwLock<HashMap<String, Arc<dyn Tool>>>>,
    pub(super) mcp_policy: Arc<StdRwLock<McpPolicyIndex>>,
    pub(super) configured_mcp_servers: Arc<AtomicUsize>,
    pub(super) skills: Arc<RwLock<SkillRegistry>>,
    pub(super) compaction: Arc<RwLock<CompactionManager>>,
    pub(super) lazy_activation: Arc<StdRwLock<LazyActivation>>,
    /// ACP editor MCP proxies of this session (`session_mcp`), shared with
    /// every clone and kept out of `tools`.
    pub(super) session_mcp: Arc<StdRwLock<session_mcp::Overlay>>,
}

impl WeakRegistry {
    pub(super) fn upgrade(&self) -> Option<Registry> {
        Some(Registry {
            tools: self.tools.upgrade()?,
            mcp_policy: Arc::clone(&self.mcp_policy),
            configured_mcp_servers: Arc::clone(&self.configured_mcp_servers),
            skills: Arc::clone(&self.skills),
            compaction: Arc::clone(&self.compaction),
            lazy_activation: Arc::clone(&self.lazy_activation),
            session_mcp: Arc::clone(&self.session_mcp),
        })
    }
}

/// Non-owning handle to a reusable base [`Registry`] template shared across
/// independent sessions in the same workspace and policy configuration.
///
/// Every handle is `Weak` so the template auto-evicts as soon as the last
/// session referencing it drops, releasing its tool map and MCP manager with
/// zero retention.
pub(crate) struct RegistryTemplate {
    tools: Weak<RwLock<HashMap<String, Arc<dyn Tool>>>>,
    mcp_policy: Weak<StdRwLock<McpPolicyIndex>>,
    configured_mcp_servers: Weak<AtomicUsize>,
    skills: Weak<RwLock<SkillRegistry>>,
    lazy_activation: Weak<StdRwLock<LazyActivation>>,
}

impl RegistryTemplate {
    /// Upgrade into an independent session [`Registry`] sharing the template's
    /// read-mostly maps while giving the new session a fresh `CompactionManager`
    /// and a fresh `session_mcp::Overlay`.
    pub(crate) fn upgrade_for_independent_session(&self) -> Option<Registry> {
        Some(Registry {
            tools: self.tools.upgrade()?,
            mcp_policy: self.mcp_policy.upgrade()?,
            configured_mcp_servers: self.configured_mcp_servers.upgrade()?,
            skills: self.skills.upgrade()?,
            compaction: Arc::new(RwLock::new(CompactionManager::new())),
            lazy_activation: self.lazy_activation.upgrade()?,
            session_mcp: Arc::default(),
        })
    }

    pub(crate) fn is_alive(&self) -> bool {
        self.tools.strong_count() > 0
    }
}

impl Registry {
    pub(crate) fn downgrade_template(&self) -> RegistryTemplate {
        RegistryTemplate {
            tools: Arc::downgrade(&self.tools),
            mcp_policy: Arc::downgrade(&self.mcp_policy),
            configured_mcp_servers: Arc::downgrade(&self.configured_mcp_servers),
            skills: Arc::downgrade(&self.skills),
            lazy_activation: Arc::downgrade(&self.lazy_activation),
        }
    }
}
